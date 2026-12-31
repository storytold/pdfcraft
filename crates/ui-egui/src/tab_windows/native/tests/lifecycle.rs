//! Regression tests for hidden and detached document windows.

use super::*;

#[test]
fn minimized_root_finishes_clean_close_and_restores_for_a_prompt() {
    for dirty in [false, true] {
        let mut host = NativeWindows::new(app()).require_native_windows();
        let ctx = egui::Context::default();
        PdfCraftApp::install_runtime(&ctx);
        if dirty {
            let id = host.root.views[0].id;
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        }
        let mut frame = eframe::Frame::_new_kittest();
        let mut input = egui::RawInput::default();
        let info = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        info.minimized = Some(true);
        info.events.push(egui::ViewportEvent::Close);
        let result = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut host, ctx, &mut frame));
        let commands = &result.viewport_commands[&ViewportId::ROOT];
        assert_eq!(commands.contains(&egui::ViewportCommand::Close), !dirty);
        assert_eq!(commands.contains(&egui::ViewportCommand::Minimized(false)), dirty);
        assert_eq!(host.root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>(), dirty);
    }
}

#[test]
fn a_native_restore_wakes_a_minimized_host_without_polling_for_repaints() {
    let (_dir, ctx, mut host, _jobs) = host_with_detached_file();
    let id = ViewportId::from_hash_of("restored document");
    host.windows[0].viewport = Some(id);
    host.windows[0].focus_requested = false;
    let mut input = egui::RawInput::default();
    input.viewports.get_mut(&ViewportId::ROOT).unwrap().minimized = Some(true);
    input.viewports.entry(id).or_default().minimized = Some(true);
    let mut frame = eframe::Frame::_new_kittest();
    host = host.with_restore_check(|_| false);
    let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut host, ctx, &mut frame));
    assert!(!host.hidden_close_paint_pending);
    host = host.with_restore_check(|_| true);
    let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut host, ctx, &mut frame));
    assert!(host.hidden_close_paint_pending);
}

#[cfg(target_os = "windows")]
#[test]
fn save_reaches_root_placement_hook() {
    #[derive(Default)]
    struct TestStore(Option<String>);
    impl eframe::Storage for TestStore {
        fn get_string(&self, _: &str) -> Option<String> {
            self.0.clone()
        }
        fn set_string(&mut self, _: &str, value: String) {
            self.0 = Some(value);
        }
        fn remove_string(&mut self, _: &str) {
            self.0 = None;
        }
        fn flush(&mut self) {}
    }
    let mut store = TestStore::default();
    let mut host = NativeWindows::new(app()).require_native_windows();
    host.root.save_window_placement = Some(Box::new(|storage| storage.set_string("placement", "saved".into())));
    eframe::App::save(&mut host, &mut store);
    assert_eq!(store.0.as_deref(), Some("saved"));
}

#[test]
fn synthetic_undo_stays_with_root_after_child_focus() {
    use craft::automation::{ControlChannel, ControlRequest};
    use serde_json::json;
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut root = app();
    root.attach_control(ControlChannel::new(receiver), None);
    let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        NativeWindows::new(root)
    });
    let ctx = harness.ctx.clone();
    let host = harness.state_mut();
    let child_id = host.root.views[0].id;
    assert!(host.root.request_detach_tab(host.root.views[0].view_key(), None));
    host.collect(&ctx);
    let root_id = host.root.active_ids().unwrap().1;
    assert_ne!(root_id, child_id);
    for id in [child_id, root_id] {
        host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    }
    harness.run_steps(3);
    let host = harness.state_mut();
    host.focus_event_seen = true;
    host.focus_window = Some(host.windows[0].key);
    let (request, answer) = ControlRequest::new("ui.key", json!({"key":"Z","modifiers":{"command":true}}));
    sender.send(request).unwrap();
    harness.run_steps(8);
    let reply = answer.try_recv().expect("control channel replied");
    let host = harness.state();
    assert!(host.root.session.get(child_id).unwrap().dirty, "child received synthetic Undo: {reply}");
    assert!(!host.root.session.get(root_id).unwrap().dirty, "root did not receive synthetic Undo: {reply}");
}

#[test]
fn repeated_child_logic_failures_still_drain_opens_and_allow_a_clean_close() {
    let (dir, ctx, mut host, jobs) = host_with_detached_file();
    let mut frame = eframe::Frame::_new_kittest();
    let path = dir.path().join("pending.pdf");
    std::fs::copy(dir.path().join("a.pdf"), &path).unwrap();
    // A native child normally has an independent executor. Keep this open pending
    // deterministically until the third failed frame has entered recovery.
    host.windows[0].app.opens = crate::open_worker::queue(&host.root.host, craft::host::Wake::none());
    assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
        assert_eq!(child.open_path_in_group(&path.to_string_lossy(), None), crate::OpenOutcome::Pending);
        child.panic_next = Some(crate::frame_guard::FramePart::Logic);
    }));
    for i in 0..5 {
        let app = &mut host.windows[0].app;
        if i >= 3 {
            jobs.run_all();
            app.window_close_requested = true;
        }
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            assert!(with_shared(&mut host.root, app, |child| eframe::App::logic(child, ctx, &mut frame)));
        });
        host.finish_close_pass(&ctx);
        if host.windows.is_empty() {
            break;
        }
    }
    assert!(host.windows.is_empty(), "clean child still open, close requested = {}", host.windows[0].app.window_close_requested);
}

#[test]
fn a_failing_child_view_still_shows_its_save_dialog_and_can_retry() {
    let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 800.0)).build_eframe(|cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        let mut child = app();
        child.managed_windows = true;
        child.detached_document_window = true;
        child
    });
    let child = harness.state_mut();
    let id = child.active_ids().unwrap().1;
    child.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    child.panic_next = Some(crate::frame_guard::FramePart::Ui);
    harness.run_steps(5);
    assert!(harness.state().recovering_window());
    harness.state_mut().window_close_requested = true;
    harness.run_steps(3);
    assert!(harness.state().dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
    assert!(!harness.state().window_close_ready);
    harness.get_by_label("Cancel").click();
    harness.run_steps(3);
    harness.state_mut().panic_next = None;
    harness.get_by_label("Try again").click();
    harness.run_steps(3);
    assert!(!harness.state().recovering_window());
    assert!(harness.state().session.get(id).unwrap().dirty);
}

#[test]
fn harness_quit_preserves_a_blocked_draft_in_the_other_pane() {
    let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        NativeWindows::new(app())
    });
    let ctx = harness.ctx.clone();
    let root = &mut harness.state_mut().root;
    root.active = Some(0);
    root.split_tab(&ctx, 0, false);
    let twin = root.active.unwrap();
    let id = root.views[0].id;
    assert_ne!(twin, 0);
    assert_eq!(root.views[twin].id, id);
    root.views[twin].session.content.draft =
        Some(crate::content_ui::TextDraft::new(0, None, [20., 20., 120., 40.], "uncommitted \u{1f642}".into(), Default::default()));
    root.active = Some(0);
    harness.run_steps(2);
    let root = &mut harness.state_mut().root;
    assert!(!root.has_unsaved_work(0));
    assert!(root.views[twin].session.content.blocked().is_some());
    assert!(root.has_unsaved_work(twin));
    assert!(!root.request_quit(&ctx));
    harness.run_steps(4);
    let root = &harness.state().root;
    assert!(root.session.get(id).is_some(), "document with blocked draft closed without receiving a decision");
    assert!(root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>(), "Quit must offer a choice");
    harness.get_by_label("Cancel").click();
    harness.run_steps(3);
    let host = harness.state();
    assert!(!host.quitting);
    assert_eq!(host.root.views.iter().filter(|view| view.id == id).count(), 2);
    assert!(host.root.views[twin].session.content.blocked().is_some());
}

#[test]
fn quit_asks_for_draft_in_inactive_twin() {
    let ctx = egui::Context::default();
    let mut host = NativeWindows::new(app());
    host.root.active = Some(0);
    host.root.split_tab(&ctx, 0, false);
    let draft = host.root.active.unwrap();
    let id = host.root.views[0].id;
    assert_ne!(draft, 0);
    assert_eq!(host.root.views[draft].id, id);
    host.root.views[draft].session.fill_text = Some(crate::fill_sign::TypeBox {
        page: 0,
        at: [25., 30.],
        text: "still editing".into(),
        size: 12.,
        color: [0.; 3],
        border: Default::default(),
        focus: false,
    });
    host.root.active = Some(0);
    assert!(!host.root.has_unsaved_work(0));
    assert!(host.root.has_unsaved_work(draft));
    assert!(!host.root.request_quit(&ctx));
    for _ in 0..3 {
        host.advance_application_quit(&ctx);
        host.root.run_close_path(&ctx);
        crate::panes::frame(&mut host.root, &ctx);
        host.finish_close_pass(&ctx);
        if !host.root.managed_windows {
            break;
        }
    }
    assert!(host.root.session.get(id).is_some(), "closed without an answer, remaining views: {}", host.root.views.len());
    assert!(host.root.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>());
}

fn host_with_open_files() -> (tempfile::TempDir, egui::Context, NativeWindows, std::sync::Arc<craft::host::ManualJobs>) {
    let ctx = egui::Context::default();
    PdfCraftApp::install_runtime(&ctx);
    let jobs = std::sync::Arc::new(craft::host::ManualJobs::new());
    let services = std::sync::Arc::new(craft::host::Host::builder(crate::APP_INFO).jobs(jobs.clone()).build());
    let mut root = PdfCraftApp::for_unit_tests_on(services);
    root.set_option(&ctx, "language", "en").unwrap();
    root.reopen_last_session = true;
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.pdf", "b.pdf"] {
        let path = dir.path().join(name);
        let bytes = root.session.create_blank(300.0, 400.0, 3).unwrap();
        std::fs::write(&path, bytes.as_slice()).unwrap();
        root.open_bytes(&ctx, name, Some(path.to_string_lossy().into_owned()), bytes.to_vec()).unwrap();
    }
    (dir, ctx, NativeWindows::new(root), jobs)
}

fn host_with_detached_file() -> (tempfile::TempDir, egui::Context, NativeWindows, std::sync::Arc<craft::host::ManualJobs>) {
    let (dir, ctx, mut host, jobs) = host_with_open_files();
    assert!(host.root.request_detach_tab(host.root.views[1].view_key(), None));
    host.collect(&ctx);
    assert_eq!(host.windows.len(), 1);
    (dir, ctx, host, jobs)
}

#[test]
fn control_open_reports_pending_until_the_export_dialog_releases_the_tab() {
    use craft::automation::{ControlChannel, ControlRequest, ControlResponse};
    use serde_json::{Value, json};

    fn result(answer: std::sync::mpsc::Receiver<ControlResponse>) -> Value {
        let reply = answer.try_recv().expect("control channel replied");
        assert_eq!(reply["ok"], true, "{reply}");
        reply["result"].clone()
    }

    let (dir, _, mut host, _jobs) = host_with_open_files();
    let path = dir.path().join("b.pdf");
    let a = host.root.views[0].id;
    let b = host.root.views[1].id;
    host.root.active = Some(0);
    let (sender, receiver) = std::sync::mpsc::channel();
    host.root.attach_control(ControlChannel::new(receiver), None);
    let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        host
    });
    let send = |method: &str, params| {
        let (request, answer) = ControlRequest::new(method, params);
        sender.send(request).unwrap();
        answer
    };

    let export = send("ui.command", json!({ "id": "export.text" }));
    harness.run_steps(1);
    assert_eq!(result(export)["ran"], "export.text");

    // Read the state in the same control pass as the open, before the host routes queued requests.
    let open = send("ui.open", json!({ "path": path }));
    let state = send("ui.state", json!({}));
    harness.run_steps(1);
    let blocked = result(state);
    assert_eq!(blocked["dialog"], "export.text");
    assert_eq!(blocked["active"]["doc"], a.0);
    assert_eq!(result(open), json!({ "accepted": path, "pending": true }));

    // Routing had a turn while Export was open. Its source must still be A.
    let held = send("ui.state", json!({}));
    let dismiss = send("ui.set", json!({ "key": "dialog", "value": "none" }));
    harness.run_steps(1);
    assert_eq!(result(held)["active"]["doc"], a.0);
    result(dismiss);
    let state = send("ui.state", json!({}));
    harness.run_steps(1);
    let released = result(state);
    assert!(released["dialog"].is_null());
    assert_eq!(released["active"]["doc"], b.0);
    assert_eq!(released["documents"].as_array().unwrap().len(), 2);

    let again = send("ui.open", json!({ "path": path }));
    harness.run_steps(1);
    assert_eq!(result(again), json!({ "opened": path, "focused": true }));
}

#[test]
fn closed_root_is_excluded_from_restart() {
    let (_dir, _, host, _jobs) = host_with_detached_file();
    let mut harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        host
    });
    let root = &mut harness.state_mut().root;
    let id = root.views[0].id;
    root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    root.window_close_requested = true;
    harness.run_steps(3);
    harness.get_by_label("Don't Save").click();
    harness.run_steps(4);
    let ctx = harness.ctx.clone();
    let host = harness.state_mut();
    assert!(host.root_hidden && host.root.views.is_empty());
    assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
        child.window_close_requested = true;
        child.run_close_path(&ctx);
    }));
    host.finish_close_pass(&ctx);
    let snapshot = host.closing_settings.as_ref().unwrap();
    let restored: craft::platform::session::Session = serde_json::from_str(snapshot.session.last_session.as_deref().unwrap()).unwrap();
    let files: Vec<_> =
        restored.documents.iter().map(|d| std::path::Path::new(&d.path).file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(files, ["b.pdf"]);
}

#[test]
fn reload_clamps_both_twin_pages() {
    let (dir, ctx, mut host, _jobs) = host_with_detached_file();
    let app = &mut host.root;
    app.active = Some(0);
    app.split_tab(&ctx, 0, false);
    crate::panes::frame(app, &ctx);
    let id = app.views[0].id;
    assert_eq!(app.active, Some(1));
    assert_eq!(app.views[1].id, id);
    app.views[1].go_to_page(2);
    assert_eq!(app.views[1].current(), 2);
    let shorter = app.session.create_blank(300.0, 400.0, 1).unwrap();
    std::fs::write(dir.path().join("a.pdf"), shorter.as_slice()).unwrap();
    app.reload_request = Some(id);
    app.watch_files(&ctx);
    crate::panes::frame(app, &ctx);
    assert_eq!(app.session.get(id).unwrap().info.pages.len(), 1);
    assert_eq!([app.views[0].current(), app.views[1].current()], [0, 0]);
}

#[test]
fn a_delayed_close_of_the_hidden_host_does_not_close_an_incoming_document() {
    use eframe::App as _;

    let (dir, ctx, mut host, jobs) = host_with_detached_file();
    host.root.window_close_requested = true;
    host.root.run_close_path(&ctx);
    host.finish_close_pass(&ctx);
    assert!(host.root_hidden && host.root.views.is_empty());

    host.root.open_path(&dir.path().join("a.pdf").to_string_lossy());
    let mut frame = eframe::Frame::_new_kittest();
    let mut raw = egui::RawInput::default();
    raw.viewports.get_mut(&ViewportId::ROOT).unwrap().events.push(egui::ViewportEvent::Close);
    host.raw_input_hook(&ctx, &mut raw);
    let _ = ctx.run_logic(&raw, |ctx| host.logic(ctx, &mut frame));
    assert!(!host.root.window_close_requested);
    jobs.run_all();
    let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| host.logic(ctx, &mut frame));
    host.finish_close_pass(&ctx);
    assert!(!host.root_hidden);
    assert_eq!(host.root.views.len(), 1);
    assert_eq!(host.windows.len(), 1);
}

#[test]
fn equal_media_names_on_different_printers_do_not_change_the_selected_size() {
    let (mut root, mut child) = (app(), app());
    for (window, size) in [(&mut root, (200., 300.)), (&mut child, (400., 500.))] {
        let draft = &mut window.print_draft;
        draft.apply_printer_papers(vec![("Custom".into(), size)]);
        draft.paper = draft.papers.len() - 1;
    }
    let chosen = root.print_draft.paper_size();
    assert_ne!(chosen, child.print_draft.paper_size());
    child.sync_window_preferences(&root);
    root.sync_window_preferences(&child);
    assert_eq!(child.print_draft.paper_size(), chosen);
    assert_eq!(root.print_draft.paper_size(), chosen);
}

#[test]
fn detached_print_dialog_keeps_its_own_printers_paper_catalog_and_default() {
    let (mut root, mut child) = (app(), app());
    for (window, printer, size) in [(&mut root, "One", (200., 300.)), (&mut child, "Two", (400., 500.))] {
        let draft = &mut window.print_draft;
        draft.printer = Some(printer.into());
        draft.apply_printer_papers(vec![("Roll".into(), size)]);
        draft.paper = draft.papers.len() - 1;
    }
    root.print_draft.paper_overridden = true;
    let original = child.print_draft.clone();
    child.sync_window_preferences(&root);
    assert_eq!(child.print_draft.papers, original.papers);
    assert_eq!(child.print_draft.paper_size(), original.paper_size());
    assert_eq!(child.print_draft.paper_overridden, original.paper_overridden);
}

#[test]
fn label_mode_restores_its_custom_paper_after_another_window_removes_a_size() {
    use crate::print_paper::CustomPaper;
    use crate::print_ui::Handling;

    let (mut root, mut child) = (app(), app());
    root.print_draft.custom_papers = ["Old", "Chosen", "Other"].map(|name| CustomPaper::new(name, 240., 360.).unwrap()).to_vec();
    root.print_draft.paper = root.print_draft.papers.len() + 1;
    child.sync_window_preferences(&root);
    child.print_draft.set_handling(Handling::Label);
    root.sync_window_preferences(&child);
    assert_eq!(root.print_draft.paper_name(), "Chosen");
    let stock = child.print_draft.paper;
    root.print_draft.paper = root.print_draft.papers.len();
    root.print_draft.remove_custom_paper();
    root.print_draft.paper = root.print_draft.paper_index("Chosen").unwrap();
    child.sync_window_preferences(&root);
    assert_eq!(child.print_draft.paper, stock);
    child.print_draft.set_handling(Handling::Size);
    assert_eq!(child.print_draft.paper_name(), "Chosen");
}

#[test]
fn a_routed_command_reports_when_an_earlier_request_closed_its_document() {
    let (dir, ctx, mut host, _jobs) = host_with_detached_file();
    let path = dir.path().join("b.pdf");
    for command in ["file.close", "page.insert_blank"] {
        assert_eq!(host.root.open_path_then(&ctx, &path.to_string_lossy(), Some(command)), crate::OpenOutcome::Focused);
    }
    host.route_opens(&ctx);
    assert!(host.windows[0].app.views.is_empty());
    assert!(!host.root.session.get(host.root.views[0].id).unwrap().dirty);
    assert!(
        host.root.posted_notices.contains(&craft::ui::notices::PostedNotice::new("The document was closed before all requested commands could run"))
    );
}

#[test]
fn a_dialog_blocking_a_new_open_reveals_the_hidden_root() {
    let (dir, ctx, mut host, jobs) = host_with_detached_file();
    host.root.open_preferences();
    host.root.window_close_requested = true;
    host.root.run_close_path(&ctx);
    host.finish_close_pass(&ctx);
    assert!(host.root_hidden);
    host.root.open_path(&dir.path().join("a.pdf").to_string_lossy());
    jobs.run_all();
    host.root.poll_pending_opens(&ctx);
    host.reveal_root(&ctx);
    assert!(!host.root_hidden);
    host.root.preferences = None;
    host.root.poll_pending_opens(&ctx);
    assert_eq!(host.root.views.len(), 1);
}

#[test]
fn combine_reveals_hidden_root() {
    let (dir, ctx, mut host, _jobs) = host_with_detached_file();
    host.root.window_close_requested = true;
    host.root.run_close_path(&ctx);
    host.finish_close_pass(&ctx);
    assert!(host.root_hidden && host.root.views.is_empty());
    let paths = ["a.pdf", "b.pdf"].map(|name| dir.path().join(name).to_string_lossy().into_owned());
    host.root.combine_paths(&ctx, &paths);
    host.route_opens(&ctx);
    host.forward_hidden_notices(&ctx);
    host.reveal_root(&ctx);
    assert!(host.root.combine_showing());
    assert!(!host.root_hidden, "Combine tab is active but its window is hidden");
}

#[test]
fn a_restarted_link_open_reserves_the_path_for_other_windows() {
    let (dir, ctx, mut host, _jobs) = host_with_detached_file();
    let path = dir.path().join("pending.pdf");
    std::fs::copy(dir.path().join("a.pdf"), &path).unwrap();
    let path = path.to_string_lossy();
    assert!(host.root.window_open_paths.reserve(&path));
    let source = host.root.views[0].id;
    host.root.open_remote_link(source, path.to_string(), pdfcraft_render::RemoteDestination::Page { page: 1, view: pdfcraft_render::DestView::Top });
    assert!(host.root.pending_remote_link.is_some());
    host.root.resolve_pending_remote_link(true);
    assert!(host.root.pending_opens.is_empty());
    host.route_opens(&ctx);
    assert_eq!(host.root.pending_opens.len(), 1);
    assert!(with_shared(&mut host.root, &mut host.windows[0].app, |child| {
        assert_eq!(child.open_path_in_group(&path, None), crate::OpenOutcome::Pending);
        assert!(child.pending_opens.is_empty());
    }));
}

#[test]
fn remote_link_reuses_open_document() {
    let (dir, ctx, mut host, jobs) = host_with_detached_file();
    let child = host.windows[0].app.views[0].id;
    host.root.session.apply(child, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let source = host.root.views[0].id;
    host.root.open_remote_link(
        source,
        dir.path().join("b.pdf").to_string_lossy().into_owned(),
        pdfcraft_render::RemoteDestination::Page { page: 1, view: pdfcraft_render::DestView::Top },
    );
    assert!(host.root.pending_remote_link.is_some());
    host.root.resolve_pending_remote_link(true);
    host.route_opens(&ctx);
    jobs.run_all();
    host.root.poll_pending_opens(&ctx);
    host.route_opens(&ctx);
    let copies: Vec<_> = host.root.session.docs().iter().filter(|d| d.name == "b.pdf").map(|d| d.dirty).collect();
    assert_eq!(copies, [true], "dirty states of all B tabs");
    assert!(host.windows[0].focus_requested);
    assert_eq!(host.windows[0].app.views[0].current(), 1);
}

#[test]
fn revert_does_not_alias_new_attachment() {
    let (_dir, ctx, mut host, _jobs) = host_with_detached_file();
    let parent = host.root.views[0].id;
    for pages in [1, 2] {
        let bytes = host.root.session.create_blank(300.0, 400.0, pages).unwrap();
        let shape = pdfcraft_engine::Shape::Attachment {
            at: [20.0, 20.0],
            icon: pdfcraft_engine::AttachIcon::PushPin,
            file: format!("item-{pages}.pdf"),
            data: bytes.as_ref().clone(),
        };
        let style = pdfcraft_engine::Style::default_for(&shape);
        host.root
            .session
            .apply(
                parent,
                pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
                    page: 0,
                    shape,
                    style,
                    contents: String::new(),
                    author: String::new(),
                }),
            )
            .unwrap();
        let count = host.root.session.docs().len();
        host.root.attachment_action(&ctx, parent, 0, true);
        host.route_opens(&ctx);
        assert_eq!(
            host.root.session.docs().len(),
            count + 1,
            "opening item-{pages}.pdf, old attachment focused = {}",
            host.windows.last().unwrap().focus_requested
        );
        if pages == 1 {
            let v = host.root.views.last().unwrap();
            let (id, key) = (v.id, v.view_key());
            assert!(host.root.request_detach_tab(key, None));
            host.collect(&ctx);
            host.root.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            host.root.active = Some(0);
            host.root.revert_active(&ctx);
            assert!(host.root.session.get(parent).unwrap().info.attachments.is_empty());
        }
    }
}
