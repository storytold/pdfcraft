//! The Claude panel. Every test points the settings folder and the cache root at temp folders, so nothing touches the real `~/.claude`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::control::{app_with_files, new_app};
use crate::support::AppHarness as _;
use craft::host::{PickKind, Picked, ScriptedFiles};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::claude::ClaudeState;
use pdfcraft_ui_egui::claude::context::Chip;
use pdfcraft_ui_egui::claude::model::{Effort, Model};
use pdfcraft_ui_egui::claude::run::{Runner, TurnEvent, TurnRequest, cli_runner};
use pdfcraft_ui_egui::claude::turn::mcp_config;

/// A fresh folder in the system temp folder (tests are short-lived; the folder is small).
fn temp_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("pdfcraft-claude-it-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn harness_without_documents() -> Harness<'static, PdfCraftApp> {
    build(temp_dir(), cli_runner(), None)
}

/// A one-page PDF with `text` at the top left.
fn pdf_with_text(text: &str) -> Vec<u8> {
    let body = format!("BT /F1 24 Tf 20 250 Td ({text}) Tj ET");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 400 300] >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
    ];
    pdf_of(&objs)
}

/// A PDF of `objs`, numbered from 1, the first of them the catalog.
fn pdf_of(objs: &[String]) -> Vec<u8> {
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

/// An app whose settings folder is `settings` and whose cache root is a fresh temp folder, with `doc` open as an unsaved document.
fn build(settings: PathBuf, runner: Runner, doc: Option<Vec<u8>>) -> Harness<'static, PdfCraftApp> {
    build_on(new_app, settings, runner, doc)
}

fn build_on(
    new_app: impl FnOnce() -> PdfCraftApp + 'static,
    settings: PathBuf,
    runner: Runner,
    doc: Option<Vec<u8>>,
) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.claude = ClaudeState::new(settings, runner);
        app.claude.root = temp_dir();
        if let Some(bytes) = doc {
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, bytes).unwrap();
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        }
        app
    });
    h.run_steps(3);
    crate::support::settle(&mut h);
    h
}

/// A runner that records each request and answers with `events`.
fn fake(events: Vec<TurnEvent>) -> (Runner, Arc<Mutex<Vec<TurnRequest>>>) {
    let seen: Arc<Mutex<Vec<TurnRequest>>> = Arc::default();
    let log = seen.clone();
    let runner: Runner = Arc::new(move |req, wake| {
        log.lock().unwrap().push(req);
        let (tx, rx) = std::sync::mpsc::channel();
        for e in events.iter().cloned() {
            tx.send(e).unwrap();
        }
        wake.wake();
        rx
    });
    (runner, seen)
}

fn harness_with_fake(events: Vec<TurnEvent>) -> (Harness<'static, PdfCraftApp>, Arc<Mutex<Vec<TurnRequest>>>) {
    let (runner, seen) = fake(events);
    (build(temp_dir(), runner, None), seen)
}

fn harness_with_fake_and_doc(events: Vec<TurnEvent>) -> (Harness<'static, PdfCraftApp>, Arc<Mutex<Vec<TurnRequest>>>) {
    let (runner, seen) = fake(events);
    (build(temp_dir(), runner, Some(pdf_with_text("The quick brown fox"))), seen)
}

fn harness_with_fake_in(settings: &Path, events: Vec<TurnEvent>) -> (Harness<'static, PdfCraftApp>, Arc<Mutex<Vec<TurnRequest>>>) {
    let (runner, seen) = fake(events);
    (build(settings.to_path_buf(), runner, None), seen)
}

fn open_claude(h: &mut Harness<'static, PdfCraftApp>) {
    h.execute("file.ask_claude");
    h.run_steps(3);
}

fn wait_until(h: &mut Harness<'static, PdfCraftApp>, mut ready: impl FnMut(&PdfCraftApp) -> bool) {
    assert!(crate::support::step_until(h, |h| ready(h.state())), "timed out waiting");
}

fn type_and_send(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.state_mut().claude.input = text.into();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Send").click();
    wait_until(h, |s| s.claude.running.is_none());
    h.run_steps(2);
}

/// Opens the list of chats from the title in the header.
fn open_chats(h: &mut Harness<'static, PdfCraftApp>) {
    let is_title = |n: &egui_kittest::Node<'_>| n.accesskit_node().description().as_deref() == Some("Chats");
    h.query_all_by_role(Role::Button).find(is_title).expect("the chat's title").click();
    h.run_steps(3);
}

/// The names of the chats in the open list, top to bottom.
fn listed_chats(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    let menu = h.get_by_role_and_label(Role::Menu, "Chats");
    menu.query_all_by_role(Role::MenuItemRadio).filter_map(|n| n.accesskit_node().label()).collect()
}

/// Asks `first`, then `second` in a new chat.
fn two_chats(h: &mut Harness<'static, PdfCraftApp>, first: &str, second: &str) {
    type_and_send(h, first);
    h.get_by_role_and_label(Role::Button, "New chat").click();
    h.run_steps(3);
    type_and_send(h, second);
}

#[test]
fn the_claude_panel_toggles_with_no_document() {
    let mut h = harness_without_documents();
    assert!(h.query_by_label("Close panel").is_none());
    h.execute("file.ask_claude");
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Close panel").click();
    h.run_steps(3);
    assert!(h.query_by_label("Close panel").is_none() && !h.state().claude.open);
}

#[test]
fn a_general_question_streams_an_answer_and_keeps_the_session() {
    let (mut h, seen) = harness_with_fake(vec![TurnEvent::Session("s1".into()), TurnEvent::Delta("Hel".into()), TurnEvent::Done(Ok("Hello".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "hi");
    h.get_by_label("Hello");
    assert_eq!(seen.lock().unwrap()[0].session, None);
    type_and_send(&mut h, "again");
    assert_eq!(seen.lock().unwrap()[1].session.as_deref(), Some("s1"));
}

#[test]
fn a_new_chat_over_a_document_starts_with_this_doc_which_can_be_removed() {
    let (mut h, seen) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    wait_until(&mut h, |s| s.claude.chats.tabs[0].pending.iter().all(Chip::ready) && !s.claude.chats.tabs[0].pending.is_empty());
    assert!(matches!(h.state().claude.chats.tabs[0].pending[..], [Chip::ThisDoc { .. }]));
    h.get_by_role_and_label(Role::Button, "Remove doc.pdf").click();
    h.run_steps(2);
    type_and_send(&mut h, "hi");
    assert_eq!(seen.lock().unwrap()[0].prompt, "hi");
}

#[test]
fn a_failed_turn_shows_its_error_and_is_not_an_answer() {
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Done(Err("Not logged in".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "hi");
    h.get_by_label("Claude isn’t signed in");
    h.get_by_role_and_label(Role::Button, "Ask again");
    let turn = &h.state().claude.chats.tabs[0].turns[0];
    assert!(turn.answer.is_empty() && turn.error.is_some());
}

#[test]
fn send_waits_for_the_this_doc_cache() {
    let (mut h, _) = harness_with_fake(vec![]);
    open_claude(&mut h);
    h.state_mut().claude.chats.tabs[0].pending = vec![Chip::ThisDoc { doc_path: None, name: "x".into(), cache: None }];
    h.state_mut().claude.input = "q".into();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Send").accesskit_node().is_disabled());
}

#[test]
fn an_unsaved_document_gets_no_mcp_server() {
    let root = temp_dir();
    assert_eq!(mcp_config(&root, &[Chip::ThisDoc { doc_path: None, name: "x".into(), cache: Some("/c".into()) }]), None);
}

#[test]
fn chats_survive_a_restart() {
    let dir = temp_dir();
    let (mut h, _) = harness_with_fake_in(&dir, vec![TurnEvent::Session("s".into()), TurnEvent::Done(Ok("a".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "first question");
    drop(h);
    let (mut h, _) = harness_with_fake_in(&dir, vec![]);
    open_claude(&mut h);
    open_chats(&mut h);
    assert_eq!(listed_chats(&h), ["first question"]);
}

/// Selects glyphs `from..=to` of `page`, asks Claude about them with `note` and posts the comment.
fn ask_about(h: &mut Harness<'static, PdfCraftApp>, page: usize, from: usize, to: usize, note: &str) {
    h.state_mut().views[0].select_text(page, from, to);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Group, "Selection").get_by_label("Ask Claude").click();
    h.run_steps(3);
    if !note.is_empty() {
        h.query_all_by(|n| n.placeholder() == Some("Add an optional comment…")).next().expect("the comment field").type_text(note);
        h.run_steps(2);
    }
    h.get_by_role_and_label(Role::Dialog, "Ask Claude").get_by_label("Save").click();
    h.run_steps(3);
}

#[test]
fn ask_claude_on_selected_text_adds_a_tinted_chip_without_sending() {
    let (mut h, seen) = harness_with_fake_and_doc(vec![]);
    ask_about(&mut h, 0, 4, 8, "why?");
    let tab = &h.state().claude.chats.tabs[0];
    assert!(tab.pending.iter().any(|c| matches!(c, Chip::Text { quote, note, page: 0, .. } if quote == "quick" && note == "why?")));
    assert!(seen.lock().unwrap().is_empty(), "adding a comment never sends");
    assert!(!h.state().views[0].session.claude_tints.is_empty());
}

#[test]
fn two_comments_go_out_in_one_question() {
    let (mut h, seen) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("ok".into()))]);
    ask_about(&mut h, 0, 0, 2, "");
    ask_about(&mut h, 0, 10, 14, "and this");
    type_and_send(&mut h, "compare");
    let p = seen.lock().unwrap()[0].prompt.clone();
    assert!(p.contains("The") && p.find("and this") < p.find("compare"));
}

#[test]
fn a_closed_documents_chip_still_sends_and_a_click_on_it_says_so() {
    let (mut h, seen) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("ok".into()))]);
    ask_about(&mut h, 0, 4, 8, "");
    assert!(h.execute("file.close"));
    h.run_steps(3);
    type_and_send(&mut h, "q");
    assert!(seen.lock().unwrap()[0].prompt.contains("quick"));
    h.state_mut().claude_show_chip(0, 0);
    h.run_steps(2);
    assert!(h.get_all_by_label("The document of this comment is not open").count() >= 1);
}

/// Takes a snapshot of `area` on page 1, as the Snapshot tool does at the end of a drag.
fn take_snapshot(h: &mut Harness<'static, PdfCraftApp>, index: usize, area: [f32; 4]) {
    assert!(h.execute("edit.snapshot"));
    h.run_steps(2);
    h.snapshot(index, 0, area).expect("a snapshot");
    h.state_mut().views[index].session.area_pick = Some((0, area));
    h.run_steps(3);
}

#[test]
fn ask_claude_on_a_snapshot_area_adds_an_area_chip_with_a_png() {
    let (mut h, _) = harness_with_fake_and_doc(vec![]);
    take_snapshot(&mut h, 0, [10.0, 10.0, 80.0, 60.0]);
    h.get_by_role_and_label(Role::Group, "Snapshot area").get_by_label("Ask Claude").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Dialog, "Ask Claude").get_by_label("Save").click();
    h.run_steps(3);
    let png = h.state().claude.chats.tabs[0]
        .pending
        .iter()
        .find_map(|c| match c {
            Chip::Area { png, page: 0, .. } => Some(png.clone()),
            _ => None,
        })
        .expect("an area chip");
    assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));
    assert!(!h.state().views[0].session.claude_tints.is_empty());
}

#[test]
fn an_empty_answer_is_an_error_so_it_is_not_reloaded_as_interrupted() {
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Done(Ok(String::new()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "hi");
    let turn = &h.state().claude.chats.tabs[0].turns[0];
    assert!(turn.answer.is_empty() && turn.error.is_some());
}

/// A runner whose turns send `events` and then never finish; every request is kept, with the sender that holds its turn open.
fn hanging(events: Vec<TurnEvent>) -> (Runner, Arc<Mutex<Vec<TurnRequest>>>) {
    let seen: Arc<Mutex<Vec<TurnRequest>>> = Arc::default();
    let log = seen.clone();
    let senders: Arc<Mutex<Vec<std::sync::mpsc::Sender<TurnEvent>>>> = Arc::default();
    let runner: Runner = Arc::new(move |req, wake| {
        log.lock().unwrap().push(req);
        let (tx, rx) = std::sync::mpsc::channel();
        for e in events.iter().cloned() {
            tx.send(e).unwrap();
        }
        senders.lock().unwrap().push(tx);
        wake.wake();
        rx
    });
    (runner, seen)
}

fn send_and_let_stream(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.state_mut().claude.input = text.into();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Send").click();
    wait_until(h, |s| s.claude.chats.tabs[0].turns.last().is_some_and(|t| !t.answer.is_empty()));
    h.run_steps(2);
}

#[test]
fn the_square_stops_the_answer_and_leaves_what_came_back() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("half an ans".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    assert!(h.query_by_label("Send").is_none(), "the square is in the place of Send");
    h.get_by_role_and_label(Role::Button, "Stop answering (Esc)").click();
    h.run_steps(3);
    assert!(h.state().claude.running.is_none());
    assert!(seen.lock().unwrap()[0].cancel.is_set(), "the process is told to die");
    let turn = &h.state().claude.chats.tabs[0].turns[0];
    assert_eq!((turn.answer.as_str(), turn.error.as_deref()), ("half an ans", Some("Stopped")));
    assert!(h.query_by_label("Stop answering (Esc)").is_none());
    h.get_by_label("You stopped this answer.");
    h.get_by_role_and_label(Role::Button, "Ask again");
}

#[test]
fn deleting_the_chat_that_is_answering_stops_it() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    open_chats(&mut h);
    h.get_by_role_and_label(Role::Button, "Delete chat: hi").click();
    h.run_steps(3);
    assert!(seen.lock().unwrap()[0].cancel.is_set());
    let s = h.state();
    assert!(s.claude.running.is_none() && s.claude.chats.tabs.len() == 1 && s.claude.chats.tabs[0].turns.is_empty());
}

#[test]
fn quitting_stops_the_running_turn() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    drop(h);
    assert!(seen.lock().unwrap()[0].cancel.is_set());
}

#[test]
fn a_save_made_while_the_answer_streams_reloads_as_interrupted() {
    let dir = temp_dir();
    let (runner, _) = hanging(vec![TurnEvent::Delta("half an ans".into())]);
    let mut h = build(dir.clone(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    h.state_mut().claude_add_chip(Chip::File { path: dir.clone() });
    drop(h);
    let turn = &pdfcraft_ui_egui::claude::store::load(&dir).tabs[0].turns[0];
    assert_eq!(turn.error.as_deref(), Some("Interrupted"));
}

#[test]
fn a_session_that_cannot_be_resumed_is_asked_again_as_a_new_one() {
    let seen: Arc<Mutex<Vec<TurnRequest>>> = Arc::default();
    let log = seen.clone();
    let runner: Runner = Arc::new(move |req, wake| {
        let resuming = req.session.is_some();
        log.lock().unwrap().push(req);
        let (tx, rx) = std::sync::mpsc::channel();
        if resuming {
            tx.send(TurnEvent::Done(Err("No conversation found".into()))).unwrap();
        } else {
            tx.send(TurnEvent::Session("fresh".into())).unwrap();
            tx.send(TurnEvent::Done(Ok("an answer".into()))).unwrap();
        }
        wake.wake();
        rx
    });
    let mut h = build(temp_dir(), runner, None);
    h.state_mut().claude.chats.tabs[0].session = Some("stale".into());
    open_claude(&mut h);
    type_and_send(&mut h, "hi");
    assert_eq!(seen.lock().unwrap().len(), 2);
    let tab = &h.state().claude.chats.tabs[0];
    assert_eq!((tab.turns[0].answer.as_str(), tab.turns[0].error.as_deref(), tab.session.as_deref()), ("an answer", None, Some("fresh")));
}

#[test]
fn a_copy_protected_document_is_not_sent_to_claude() {
    let mut plain = pdfcraft_cos::Document::open(Arc::new(pdf_with_text("Secret"))).unwrap();
    plain
        .set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "",
            owner_password: "owner",
            permissions: -1 ^ 16,
            encrypt_metadata: true,
            seed: [5; 32],
        })
        .unwrap();
    let bytes = pdfcraft_cos::write_full(&plain, &Default::default()).unwrap();
    let (runner, _) = fake(vec![]);
    let mut h = build(temp_dir(), runner, Some(bytes));
    open_claude(&mut h);
    h.run_steps(3);
    assert!(h.state().claude.chats.tabs[0].pending.is_empty(), "no @this-doc was offered");
    assert!(h.state().claude.caching.is_empty(), "its text is not read");
    assert!(h.state_mut().claude_this_page(&egui::Context::default()).is_none());
    assert!(crate::support::shown_notice(&h).is_some_and(|n| n.contains("don't allow copying")));
}

/// A document opened while the panel is already showing: the dock must fill the window body beside the panel.
#[test]
fn the_page_view_fills_the_window_height_beside_the_panel() {
    let (mut h, _) = harness_with_fake(vec![]);
    open_claude(&mut h);
    h.state_mut().open_bytes(&egui::Context::default(), "doc.pdf", None, pdf_with_text("The quick brown fox")).unwrap();
    h.run_steps(6);
    crate::support::settle(&mut h);
    let dock = h.get_by_role_and_label(Role::Group, "Dock").rect();
    let body = h.get_by_role_and_label(Role::Group, "Document").rect();
    assert!(dock.max.y >= body.max.y - 1.0, "the dock fills the window body: dock {dock:?}, body {body:?}");
    assert!(dock.max.x < body.max.x, "the panel sits beside it");
}

#[test]
fn cmd_shift_l_toggles_the_panel() {
    let mut h = harness_without_documents();
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::L);
    h.run_steps(3);
    assert!(h.state().claude.open);
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::L);
    h.run_steps(3);
    assert!(!h.state().claude.open);
}

#[test]
fn the_title_bar_button_toggles_the_panel_with_and_without_a_document() {
    for doc in [None, Some(pdf_with_text("x"))] {
        let (runner, _) = fake(vec![]);
        let mut h = build(temp_dir(), runner, doc);
        h.get_by_role_and_label(Role::Button, "Claude panel").click();
        h.run_steps(3);
        assert!(h.state().claude.open, "the button opens the panel");
        assert_eq!(
            h.get_by_role_and_label(Role::Button, "Claude panel").accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True),
            "it shows as active"
        );
        h.get_by_role_and_label(Role::Button, "Claude panel").click();
        h.run_steps(3);
        assert!(!h.state().claude.open);
    }
}

#[test]
fn a_context_chip_alone_is_enough_to_send() {
    let dir = temp_dir();
    let (mut h, seen) = harness_with_fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    h.state_mut().claude_add_chip(Chip::File { path: dir });
    h.run_steps(2);
    assert!(!h.get_by_role_and_label(Role::Button, "Send").accesskit_node().is_disabled());
    h.get_by_role_and_label(Role::Button, "Send").click();
    wait_until(&mut h, |s| s.claude.running.is_none());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn enter_sends_and_shift_enter_adds_a_line() {
    let (mut h, seen) = harness_with_fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").click();
    h.run_steps(2);
    h.event(egui::Event::Text("one".into()));
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    h.event(egui::Event::Text("two".into()));
    h.run_steps(3);
    assert!(seen.lock().unwrap().is_empty(), "Shift+Enter did not send");
    assert!(h.state().claude.input.contains("one") && h.state().claude.input.contains("two"));
    h.key_press(egui::Key::Enter);
    wait_until(&mut h, |s| s.claude.running.is_none() && !s.claude.chats.tabs[0].turns.is_empty());
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(h.state().claude.input.is_empty());
}

#[test]
fn the_list_of_chats_switches_between_them_newest_first() {
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    two_chats(&mut h, "older", "newer");
    open_chats(&mut h);
    assert_eq!(listed_chats(&h), ["newer", "older"]);
    h.get_by_role_and_label(Role::MenuItemRadio, "older").click();
    h.run_steps(3);
    assert_eq!(h.state().claude.chats.active, 0);
    assert!(h.query_by_role_and_label(Role::Menu, "Chats").is_none(), "a pick closes the list");
}

#[test]
fn a_new_chat_is_not_added_beside_an_empty_one_nor_listed_once_left() {
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "asked");
    for _ in 0..2 {
        // The title of an empty chat reads "New chat" too; the button is the last of the two.
        h.query_all_by_role_and_label(Role::Button, "New chat").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().claude.chats.tabs.len(), 2);
    }
    open_chats(&mut h);
    h.get_by_role_and_label(Role::MenuItemRadio, "asked").click();
    h.run_steps(3);
    open_chats(&mut h);
    assert_eq!(listed_chats(&h), ["asked"]);
}

#[test]
fn the_list_of_chats_works_from_the_keyboard() {
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    two_chats(&mut h, "older", "newer");
    open_chats(&mut h);
    // The list opens on the current chat; the next row is the older one.
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().claude.chats.active, 0);
}

#[test]
fn deleting_an_earlier_chat_keeps_the_answer_in_its_own_chat() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    let asked = |title: &str| pdfcraft_ui_egui::claude::store::ChatTab {
        title: title.into(),
        turns: vec![pdfcraft_ui_egui::claude::store::Turn { question: title.into(), answer: "done".into(), ..Default::default() }],
        ..Default::default()
    };
    h.state_mut().claude.chats.tabs = vec![asked("first"), asked("second")];
    h.state_mut().claude.chats.active = 1;
    open_claude(&mut h);
    h.state_mut().claude.input = "more".into();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run_steps(3);
    open_chats(&mut h);
    h.get_by_role_and_label(Role::Button, "Delete chat: first").click();
    wait_until(&mut h, |s| s.claude.chats.tabs[0].turns.last().is_some_and(|t| t.answer == "part"));
    let s = h.state();
    assert_eq!((s.claude.chats.tabs.len(), s.claude.chats.tabs[0].title.as_str()), (1, "second"));
    assert!(s.claude.answering_here() && !seen.lock().unwrap()[0].cancel.is_set());
}

#[test]
fn another_chat_shows_no_stop_and_esc_there_does_not_stop_it() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    h.get_by_role_and_label(Role::Button, "New chat").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Stop").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!seen.lock().unwrap()[0].cancel.is_set());
}

#[test]
fn a_starter_sends_a_question_about_the_document() {
    let (mut h, seen) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    h.get_by_label("Ask about doc.pdf");
    // Before the text is read: the question waits for it.
    h.get_by_role_and_label(Role::Button, "Summarize this document").click();
    wait_until(&mut h, |s| s.claude.running.is_none() && !s.claude.chats.tabs[0].turns.is_empty());
    let prompt = seen.lock().unwrap()[0].prompt.clone();
    assert!(prompt.contains("doc.pdf") && prompt.ends_with("Summarize this document"), "{prompt}");
}

#[test]
fn an_error_shows_in_the_commands_own_words() {
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Done(Err("Fable 5.2 requires usage credits".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "hi");
    h.get_by_label("Claude couldn’t answer");
    h.get_by_label("Fable 5.2 requires usage credits");
    assert!(h.query_by_label("You stopped this answer.").is_none());
}

#[test]
fn esc_closes_the_menu_first_then_stops() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    open_chats(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().claude.menu.is_none() && h.state().claude.running.is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().claude.running.is_none() && seen.lock().unwrap()[0].cancel.is_set());
}

#[test]
fn esc_stops_the_answer_while_the_text_has_the_focus() {
    let (runner, _) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    type_in(&mut h, "next");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().claude.running.is_none());
    h.event(egui::Event::Text("!".into()));
    h.run_steps(2);
    assert_eq!(h.state().claude.input, "next!", "the text keeps the focus");
}

/// Clicks into the input and types `text`.
fn type_in(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").click();
    h.run_steps(2);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(3);
}

#[test]
fn send_and_the_square_stay_inside_the_window() {
    let (runner, _) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    h.set_size(egui::vec2(900.0, 500.0));
    open_claude(&mut h);
    let edge = h.get_by_role_and_label(Role::Button, "Close panel").rect().right() + 8.0 - 400.0;
    // The panel at 360 points, through its handle, whose value is the panel's share of the room.
    let handle = h.query_all_by_role(Role::Splitter).find(|n| (n.rect().center().x - edge).abs() < 2.0).expect("the panel's handle");
    let share = handle.accesskit_node().numeric_value().unwrap();
    handle.set_value_accesskit(share * 360.0 / 400.0);
    h.run_steps(4);
    for i in 0..8 {
        h.state_mut().claude_add_chip(Chip::File { path: format!("/a folder/A file with a rather long name, number {i}.txt").into() });
    }
    h.run_steps(3);
    h.state_mut().claude.input = "a line that is long enough to wrap in a panel this narrow, twice\n".repeat(30);
    h.run_steps(4);
    let inside = |h: &Harness<'static, PdfCraftApp>, last: &str| {
        for name in ["Add files, folders or pages", "Model and effort: Opus 5.6, Medium", last] {
            let rect = h.get_by_role_and_label(Role::Button, name).rect();
            assert!(rect.left() > edge + 35.0 && rect.right() <= edge + 400.0 && rect.bottom() <= 500.0, "{name}: {rect:?}");
        }
    };
    inside(&h, "Send");
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run_steps(4);
    h.state_mut().claude.input = "again\n".repeat(30);
    h.run_steps(3);
    inside(&h, "Stop answering (Esc)");
}

#[test]
fn enter_belongs_to_an_input_method_while_it_composes() {
    let (mut h, seen) = harness_with_fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    type_in(&mut h, "a");
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "vie".into(), active_range_chars: None }));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(seen.lock().unwrap().is_empty() && !h.state().claude.input.contains('\n'));
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("việt".into())));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    wait_until(&mut h, |s| !s.claude.chats.tabs[0].turns.is_empty());
    assert_eq!(seen.lock().unwrap()[0].prompt, "aviệt");
}

/// An app over `paper.pdf` in a folder that also has `notes.txt`; returns the folder too.
fn over_a_file(events: Vec<TurnEvent>) -> (Harness<'static, PdfCraftApp>, Arc<Mutex<Vec<TurnRequest>>>, PathBuf) {
    let dir = temp_dir();
    std::fs::write(dir.join("notes.txt"), "n").unwrap();
    let paper = dir.join("paper.pdf");
    std::fs::write(&paper, pdf_with_pages(3)).unwrap();
    let (mut h, seen) = harness_with_fake(events);
    h.state_mut().open_bytes(&egui::Context::default(), "paper.pdf", Some(paper.display().to_string()), pdf_with_pages(3)).unwrap();
    h.state_mut().set_option(&egui::Context::default(), "left", "closed").unwrap();
    h.run_steps(3);
    open_claude(&mut h);
    wait_until(&mut h, |s| !s.claude.chats.tabs[0].pending.is_empty() && s.claude.chats.tabs[0].pending.iter().all(Chip::ready));
    (h, seen, dir)
}

#[test]
fn the_mention_menu_shows_names_inside_the_window() {
    let (mut h, _, dir) = over_a_file(vec![]);
    type_in(&mut h, "@");
    let menu = h.get_by_role_and_label(Role::Menu, "Mention a PDF");
    let rows: Vec<String> = menu.query_all_by_role(Role::MenuItem).filter_map(|n| n.accesskit_node().label()).collect();
    assert_eq!(rows, ["This page", "Whole document", "paper.pdf", "notes.txt"]);
    let shown = menu.query_all_by_role(Role::MenuItem).map(|n| n.rect()).reduce(egui::Rect::union).unwrap();
    assert!(shown.left() > 1000.0 && shown.right() <= 1400.0 && shown.top() > 0.0, "{shown:?}");
    let field = h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").rect();
    assert!(shown.bottom() <= field.top());
    h.event(egui::Event::Text("zzz".into()));
    h.run_steps(3);
    h.get_by_label("No matching files");
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn enter_in_the_mention_menu_picks_and_does_not_send() {
    let (mut h, seen, dir) = over_a_file(vec![]);
    type_in(&mut h, "read @not");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(seen.lock().unwrap().is_empty());
    let pending = &h.state().claude.chats.tabs[0].pending;
    assert!(pending.contains(&Chip::File { path: dir.join("notes.txt") }), "{pending:?}");
    assert_eq!(h.state().claude.input, "read ");
    // The caret is where the word was, and the arrows choose the row that Tab picks.
    h.event(egui::Event::Text("@".into()));
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    let pending = &h.state().claude.chats.tabs[0].pending;
    assert!(pending.contains(&Chip::File { path: dir.join("paper.pdf") }), "{pending:?}");
    assert_eq!(h.state().claude.input, "read ");
}

#[test]
fn esc_keeps_the_mention_menu_closed_until_another_at() {
    let (mut h, _, _) = over_a_file(vec![]);
    type_in(&mut h, "@n");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.event(egui::Event::Text("o".into()));
    h.run_steps(3);
    assert!(h.state().claude.menu.is_none() && h.state().claude.input == "@no");
    h.event(egui::Event::Text(" @".into()));
    h.run_steps(3);
    assert!(h.state().claude.menu.is_some());
}

#[test]
fn answers_show_as_markdown_not_as_source() {
    let md = "# Heading\n\nSome **bold** words and `code` here.\n\n- first\n- second\n\n```\nlet x = 1;\n```\n";
    let (mut h, _) = harness_with_fake(vec![TurnEvent::Delta(md.into()), TurnEvent::Done(Ok(md.into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "hi");
    h.get_by_label_contains("Heading");
    h.get_by_label_contains("Some bold words and code here.");
    h.get_by_label_contains("first");
    h.get_by_label_contains("let x = 1;");
    assert!(
        h.query_by_label_contains("**").is_none() && h.query_by_label_contains("```").is_none() && h.query_by_label_contains("# Heading").is_none()
    );
}

#[test]
fn a_running_turn_shows_that_claude_is_working_until_it_ends() {
    let (runner, _) = hanging(vec![]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    h.state_mut().claude.input = "hi".into();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run_steps(3);
    h.get_by_label("Working on it");
}

#[test]
fn a_question_sits_under_its_quote_on_the_right_and_before_the_answer() {
    let (mut h, _) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("the answer".into()))]);
    ask_about(&mut h, 0, 4, 8, "");
    type_and_send(&mut h, "my question");
    let quote = h.get_by_role_and_label(Role::Link, "p. 1 “quick”").rect();
    let question = h.query_all_by_role(Role::Label).find(|n| n.accesskit_node().value().as_deref() == Some("my question")).unwrap().rect();
    let answer = h.get_by_label("the answer").rect();
    assert!(quote.bottom() <= question.top() && question.bottom() <= answer.top(), "{quote:?} {question:?} {answer:?}");
    assert!(question.left() > answer.left() && question.right() > answer.right() - 40.0, "{question:?} {answer:?}");
}

/// An `n`-page PDF whose pages say "Page 1", "Page 2"…
fn pdf_with_pages(n: usize) -> Vec<u8> {
    let kids: String = (0..n).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {n} /MediaBox [0 0 400 300] >>"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for i in 0..n {
        let body = format!("BT /F1 24 Tf 20 250 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    pdf_of(&objs)
}

/// An app over a 3-page document whose chat has the whole document in its next question and answers `answer`.
fn answering_about_a_document(answer: &str) -> (Harness<'static, PdfCraftApp>, Arc<Mutex<Vec<TurnRequest>>>) {
    let (runner, seen) = fake(vec![TurnEvent::Done(Ok(answer.into()))]);
    let mut h = build(temp_dir(), runner, Some(pdf_with_pages(3)));
    open_claude(&mut h);
    wait_until(&mut h, |s| s.claude.chats.tabs[0].pending.iter().all(Chip::ready) && !s.claude.chats.tabs[0].pending.is_empty());
    (h, seen)
}

#[test]
fn a_page_chip_goes_to_its_page() {
    let (mut h, _) = answering_about_a_document("See [p. 3].");
    type_and_send(&mut h, "where?");
    h.get_by_role_and_label(Role::Link, "Go to page 3").click();
    wait_until(&mut h, |s| s.views[0].current() == 2);
}

#[test]
fn a_page_past_the_end_is_plain_text() {
    let (mut h, _) = answering_about_a_document("See [p. 999].");
    type_and_send(&mut h, "where?");
    h.get_by_label("See [p. 999].");
    assert!(h.query_by_role(Role::Link).is_none());
}

#[test]
fn with_two_documents_an_unnamed_page_is_plain_text() {
    let (mut h, _) = answering_about_a_document("See [p. 2] and [other.pdf, p. 3].");
    h.state_mut().open_bytes(&egui::Context::default(), "other.pdf", None, pdf_with_pages(3)).unwrap();
    h.state_mut().claude_add_chip(Chip::ThisPage { doc_path: None, name: "other.pdf".into(), page: 0, text: String::new(), png: PathBuf::new() });
    h.run_steps(3);
    type_and_send(&mut h, "compare");
    // The page that was sent with the question is a link of its own.
    let answer_links = h.query_all_by_role(Role::Link).filter(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Go to page"))).count();
    assert_eq!(answer_links, 1, "only the page with a file name is a link");
    h.get_by_role_and_label(Role::Link, "Go to page 3").click();
    wait_until(&mut h, |s| s.views[1].current() == 2);
    assert_eq!(h.state().views[0].current(), 0);
}

#[test]
fn a_reference_to_a_closed_document_is_plain_text() {
    let (mut h, _) = answering_about_a_document("See [p. 3].");
    type_and_send(&mut h, "where?");
    assert!(h.execute("file.close"));
    h.run_steps(3);
    assert!(h.query_by_role(Role::Link).is_none());
}

#[test]
fn ask_again_adds_a_turn_after_an_answer_and_replaces_a_failed_one() {
    let (mut h, seen) = harness_with_fake(vec![TurnEvent::Session("s1".into()), TurnEvent::Done(Ok("an answer".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "one");
    h.get_by_role_and_label(Role::Button, "Ask again").click();
    wait_until(&mut h, |s| s.claude.chats.tabs[0].turns.len() == 2 && s.claude.running.is_none());
    assert_eq!(seen.lock().unwrap()[1].prompt, "one");
    h.state_mut().claude.chats.tabs[0].turns[1].error = Some("no network".into());
    h.state_mut().claude_ask_again(1);
    wait_until(&mut h, |s| s.claude.running.is_none());
    let turns = &h.state().claude.chats.tabs[0].turns;
    assert_eq!((turns.len(), turns[1].question.as_str(), turns[1].error.as_deref()), (2, "one", None));
}

#[test]
fn ask_again_waits_for_the_running_answer() {
    let (runner, seen) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    h.state_mut().claude_ask_again(0);
    assert_eq!((seen.lock().unwrap().len(), h.state().claude.chats.tabs[0].turns.len()), (1, 1));
}

/// Opens one of the menus of the input's bottom row, by the start of the button's name.
fn open_menu(h: &mut Harness<'static, PdfCraftApp>, name: &str) {
    let named = |n: &egui_kittest::Node<'_>| n.accesskit_node().label().is_some_and(|l| l.starts_with(name));
    h.query_all_by_role(Role::Button).find(named).expect("the menu's button").click();
    h.run_steps(3);
}

#[test]
fn the_model_choice_goes_into_the_request_and_survives_a_restart() {
    let settings = temp_dir();
    let (mut h, seen) = harness_with_fake_in(&settings, vec![TurnEvent::Done(Ok("ok".into()))]);
    open_claude(&mut h);
    open_menu(&mut h, "Model and effort");
    h.get_by_role_and_label(Role::MenuItemRadio, "Haiku 5.5").click();
    h.run_steps(3);
    // The menu stays open for the effort.
    h.get_by_role_and_label(Role::MenuItemRadio, "High").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Model and effort: Haiku 5.5, High");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    type_and_send(&mut h, "hi");
    let sent = seen.lock().unwrap();
    assert_eq!((sent[0].model, sent[0].effort), (Model::Haiku, Effort::High));
    drop(sent);
    drop(h);
    let (h, _) = harness_with_fake_in(&settings, Vec::new());
    assert_eq!((h.state().claude.chats.model(), h.state().claude.chats.effort()), (Model::Haiku, Effort::High));
}

#[test]
fn a_picked_folder_becomes_a_chip_and_is_granted() {
    let files = Arc::new(ScriptedFiles::held());
    let (runner, seen) = fake(vec![TurnEvent::Done(Ok("ok".into()))]);
    let service = files.clone();
    let mut h = build_on(move || app_with_files(service), temp_dir(), runner, None);
    open_claude(&mut h);
    open_menu(&mut h, "Add files, folders or pages");
    h.get_by_role_and_label(Role::MenuItem, "Add folder").click();
    h.run_steps(3);
    assert_eq!(files.requests().last().map(|r| r.kind), Some(PickKind::Folder));
    // The folder goes to the chat that asked for it, though another shows by the time it is picked.
    h.state_mut().claude.chats.new_tab();
    let folder = temp_dir();
    files.answer(Picked::Paths(vec![folder.clone()]));
    h.run_steps(3);
    let tabs = &h.state().claude.chats.tabs;
    assert_eq!((tabs[0].pending.len(), tabs[1].pending.len()), (1, 0));
    h.state_mut().claude.chats.active = 0;
    type_and_send(&mut h, "what is in it?");
    assert!(seen.lock().unwrap()[0].add_dirs.contains(&folder));
}

#[test]
fn cmd_u_opens_the_file_picker_only_while_the_panel_is_open() {
    let files = Arc::new(ScriptedFiles::held());
    let service = files.clone();
    let mut h = build_on(move || app_with_files(service), temp_dir(), fake(Vec::new()).0, None);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::U);
    h.run_steps(3);
    assert_eq!(files.open(), 0);
    open_claude(&mut h);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::U);
    h.run_steps(3);
    assert_eq!(files.open(), 1);
}

#[test]
fn mention_a_pdf_in_the_add_menu_opens_the_mention_menu() {
    let (mut h, _) = harness_with_fake_and_doc(Vec::new());
    open_claude(&mut h);
    open_menu(&mut h, "Add files, folders or pages");
    h.get_by_role_and_label(Role::MenuItem, "Mention a PDF").click();
    h.run_steps(5);
    assert_eq!(h.state().claude.input, "@");
    h.get_by_role_and_label(Role::MenuItem, "Whole document");
    // Typing goes on in the text.
    h.event(egui::Event::Text("this".into()));
    h.run_steps(3);
    assert_eq!(h.state().claude.input, "@this");
}

/// Whatever an answer holds, it is laid out in the panel's width; it never pushes the panel's edge.
#[test]
fn an_answer_leaves_the_panel_as_wide_as_it_was() {
    let long = "a_name_with_no_place_to_break_".repeat(8);
    let answer = format!(
        "The third of the three setups is the fastest one here [p. 3].\n\n- The second needs a longer warm-up, which the authors explain by the size of the cache [p. 4]\n- One\n\n1. {long}\n\n```\nlet {long} = 1;\n```\n\n> {long}\n\n| a | b |\n|---|---|\n| {long} | [p. 2] |"
    );
    let (mut h, _) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok(answer))]);
    open_claude(&mut h);
    let before = h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").rect().left();
    type_and_send(&mut h, &format!("what is {long}?"));
    h.run_steps(20);
    let after = h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").rect().left();
    assert!((after - before).abs() < 1.0, "the input's left edge went from {before} to {after}");
}

#[test]
fn the_answers_of_a_long_chat_all_start_at_the_same_edge() {
    let (mut h, _) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("The same answer\n\n- [p. 2] says so".into()))]);
    h.set_size(egui::vec2(1000.0, 1000.0));
    open_claude(&mut h);
    for question in ["one", "two", "three", "four"] {
        type_and_send(&mut h, question);
    }
    let panel = h.get_by_role_and_label(Role::Button, "Close panel").rect().right() + 8.0 - 400.0;
    let lefts: Vec<f32> = h.query_all_by_label("The same answer").map(|n| n.rect().left()).collect();
    assert_eq!(lefts.len(), 4);
    assert!(lefts.iter().all(|x| *x > panel && (x - lefts[0]).abs() < 0.5), "{lefts:?} in a panel from {panel}");
}

#[test]
fn ask_again_is_on_one_line_with_the_text_beside_it() {
    let (runner, _) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hello");
    h.get_by_role_and_label(Role::Button, "Stop answering (Esc)").click();
    h.run_steps(4);
    let text = h.get_by_label("You stopped this answer.").rect();
    let button = h.get_by_role_and_label(Role::Button, "Ask again").rect();
    assert!((text.center().y - button.center().y).abs() < 1.0, "{text} and {button}");
}

#[test]
fn a_click_in_the_text_closes_a_menu_and_its_button_toggles_it() {
    let (mut h, _) = harness_with_fake_and_doc(Vec::new());
    open_claude(&mut h);
    for (button, item) in [("Add files, folders or pages", "Add folder"), ("Model and effort", "Opus 5.6")] {
        let open = |h: &Harness<'static, PdfCraftApp>| h.query_by_label(item).is_some();
        open_menu(&mut h, button);
        assert!(open(&h), "{button} opens");
        open_menu(&mut h, button);
        assert!(!open(&h), "{button} closes its own menu");
        open_menu(&mut h, button);
        h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").click();
        h.run_steps(3);
        assert!(!open(&h), "a click in the text closes the menu of {button}");
        assert!(h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").is_focused());
    }
}

#[test]
fn a_click_on_send_or_stop_leaves_the_keys_with_the_text() {
    let (runner, _) = hanging(vec![TurnEvent::Delta("part".into())]);
    let mut h = build(temp_dir(), runner, Some(pdf_with_text("Hello")));
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hello");
    let has_keys = |h: &Harness<'static, PdfCraftApp>| h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").is_focused();
    assert!(has_keys(&h), "after Send");
    h.get_by_role_and_label(Role::Button, "Stop answering (Esc)").click();
    h.run_steps(4);
    assert!(has_keys(&h), "after Stop");
}

/// The shell may lay the panel out once at another height before it draws it; that must not move the transcript.
#[test]
fn a_chat_longer_than_the_panel_ends_just_above_the_input() {
    let (mut h, _) = harness_with_fake_and_doc(vec![TurnEvent::Done(Ok("A line\n\n".repeat(6)))]);
    open_claude(&mut h);
    for question in ["one", "two", "three", "four"] {
        type_and_send(&mut h, question);
    }
    h.state_mut().claude.set_runner(hanging(vec![TurnEvent::Delta("part".into())]).0);
    h.state_mut().claude.input = "five".into();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run_steps(6);
    h.get_by_role_and_label(Role::Button, "Stop answering (Esc)").click();
    h.run_steps(4);
    let ends = |h: &Harness<'static, PdfCraftApp>| {
        let input = h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").rect().top();
        (h.get_by_label("You stopped this answer.").rect().bottom(), input)
    };
    // The shell measures the panel in the first frame at a new size.
    h.set_size(egui::vec2(1000.0, 800.0));
    h.step();
    let (end, input) = ends(&h);
    assert!(input - end < 80.0, "the chat ends at {end}, far above the input at {input}");
    h.run_steps(4);
    let (end, input) = ends(&h);
    assert!(end < input && input - end < 80.0, "the chat ends at {end} and the input starts at {input}");
}

/// Answers as `claude` does, with the message the next question can go back to.
fn answered(answer: &str) -> Vec<TurnEvent> {
    vec![TurnEvent::Session("s1".into()), TurnEvent::Message("m1".into()), TurnEvent::Done(Ok(answer.into()))]
}

fn paste_picture(h: &mut Harness<'static, PdfCraftApp>) {
    h.event(egui::Event::PasteImage(Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GREEN))));
    h.run_steps(4);
}

fn press(h: &mut Harness<'static, PdfCraftApp>, button: &str) {
    h.get_by_role_and_label(Role::Button, button).click();
    h.run_steps(4);
}

/// Types `text` where the caret is.
fn keys(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run_steps(3);
}

/// The question box has the keys, with `text` typed in it.
fn write(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").click();
    h.run_steps(3);
    keys(h, text);
}

#[test]
fn a_pasted_picture_goes_between_the_text_to_claude_and_into_the_question() {
    let (mut h, seen) = harness_with_fake(answered("Yes"));
    open_claude(&mut h);
    write(&mut h, "is ");
    paste_picture(&mut h);
    keys(&mut h, " like ");
    paste_picture(&mut h);
    keys(&mut h, "?");
    assert_eq!(h.state().claude.input, "is [Image 1] like [Image 2]?");
    press(&mut h, "Send");
    wait_until(&mut h, |s| s.claude.running.is_none());
    h.run_steps(2);

    let images = h.state().claude.chats.tabs[0].turns[0].images.clone();
    let prompt = seen.lock().unwrap()[0].prompt.clone();
    let place = |png: &Path| prompt.find(&png.display().to_string()).expect("the prompt names the file");
    assert!(prompt.find("is [") < Some(place(&images[0].png)) && place(&images[0].png) < place(&images[1].png));
    assert!(images.iter().all(|p| p.png.is_file()));
    let (first, like, second) = (h.get_by_label("Image 1").rect(), h.get_by_label("like?").rect(), h.get_by_label("Image 2").rect());
    assert!(first.bottom() <= like.top() && like.bottom() <= second.top(), "the pictures stand between the text");
    assert!(h.state().claude.input.is_empty() && h.query_by_label("Remove Image 1").is_none());
}

#[test]
fn a_picture_goes_with_its_marker_and_the_marker_with_its_chip() {
    let (mut h, _) = harness_with_fake(vec![]);
    open_claude(&mut h);
    write(&mut h, "see ");
    paste_picture(&mut h);
    paste_picture(&mut h);
    h.key_press(egui::Key::Backspace);
    h.run_steps(3);
    assert_eq!(h.state().claude.input, "see [Image 1]", "Backspace takes the whole marker");
    assert!(h.query_by_label("Remove Image 2").is_none());
    keys(&mut h, "!");
    assert_eq!(h.state().claude.input, "see [Image 1]!", "the caret stays where the marker was");
    press(&mut h, "Remove Image 1");
    assert_eq!(h.state().claude.input, "see!");
}

#[test]
fn a_picture_replaces_the_selected_text_and_text_on_the_clipboard_wins() {
    let (mut h, _) = harness_with_fake(vec![]);
    open_claude(&mut h);
    write(&mut h, "this");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    paste_picture(&mut h);
    assert_eq!(h.state().claude.input, "[Image 1]");
    h.event(egui::Event::Paste("words".into()));
    h.run_steps(3);
    assert_eq!(h.state().claude.input, "[Image 1]words");
}

#[test]
fn a_picture_pasted_outside_the_box_is_not_put_in_the_question() {
    let (mut h, _) = harness_with_fake_and_doc(vec![]);
    open_claude(&mut h);
    h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").click();
    h.run_steps(3);
    let page = h.state().views[0].page_screen_rect(0).unwrap().center();
    click_at(&mut h, page);
    paste_picture(&mut h);
    assert!(h.state().claude.input.is_empty() && h.query_by_label("Remove Image 1").is_none());
}

#[test]
fn a_picture_whose_file_is_gone_is_named_in_the_question() {
    let settings = temp_dir();
    let (mut h, _) = harness_with_fake_in(&settings, answered("Yes"));
    open_claude(&mut h);
    write(&mut h, "see ");
    paste_picture(&mut h);
    press(&mut h, "Send");
    wait_until(&mut h, |s| s.claude.running.is_none());
    std::fs::remove_file(&h.state().claude.chats.tabs[0].turns[0].images[0].png).unwrap();
    drop(h);
    let (mut h, _) = harness_with_fake_in(&settings, vec![]);
    open_claude(&mut h);
    h.get_by_label("[Image 1] Picture not found");
}

fn click_at(h: &mut Harness<'static, PdfCraftApp>, at: egui::Pos2) {
    drag(h, at, at);
}

/// Presses at `from` and releases at `to`.
fn drag(h: &mut Harness<'static, PdfCraftApp>, from: egui::Pos2, to: egui::Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.hover_at(from);
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(from + (to - from) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.event(button(to, false));
    h.run_steps(3);
}

/// Selects all of the answer `answer`.
fn select_answer(h: &mut Harness<'static, PdfCraftApp>, answer: &str) {
    let rect = h.get_by_label(answer).rect();
    drag(h, rect.left_center() + egui::vec2(1.0, 0.0), rect.right_center() - egui::vec2(0.5, 0.0));
}

#[test]
fn selected_text_of_the_conversation_can_be_quoted_in_the_next_question() {
    let (mut h, seen) = harness_with_fake(answered("The limit is two"));
    open_claude(&mut h);
    type_and_send(&mut h, "why");
    select_answer(&mut h, "The limit is two");
    let bar = h.get_by_role_and_label(Role::Button, "Quote").rect();
    assert!(!bar.intersects(h.get_by_label("The limit is two").rect()), "the bar leaves the text to be read");
    press(&mut h, "Quote");
    assert!(h.query_by_label("Quote").is_none());
    h.get_by_label("“The limit is two”");
    type_and_send(&mut h, "of what");
    let second = seen.lock().unwrap()[1].clone();
    assert!(second.prompt.find("The limit is two") < second.prompt.find("of what"));
    assert_eq!((second.session.as_deref(), second.fork), (Some("s1"), false), "the same conversation");
}

#[test]
fn the_selection_bar_closes_with_escape_and_a_press_elsewhere() {
    let (mut h, _) = harness_with_fake(answered("The limit is two"));
    open_claude(&mut h);
    type_and_send(&mut h, "why");
    select_answer(&mut h, "The limit is two");
    h.get_by_label("Quote");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Quote").is_none() && h.state().claude.open);
    select_answer(&mut h, "The limit is two");
    h.get_by_label("Quote");
    let below = h.get_by_label("The limit is two").rect().center_bottom() + egui::vec2(0.0, 120.0);
    click_at(&mut h, below);
    assert!(h.query_by_label("Quote").is_none());
}

#[test]
fn text_selected_in_the_question_box_offers_no_bar() {
    let (mut h, _) = harness_with_fake(answered("The limit is two"));
    open_claude(&mut h);
    type_and_send(&mut h, "why");
    write(&mut h, "some words");
    let rect = h.get_by_role_and_label(Role::MultilineTextInput, "Ask Claude").rect();
    drag(&mut h, rect.left_top() + egui::vec2(2.0, 8.0), rect.left_top() + egui::vec2(60.0, 8.0));
    assert!(h.query_by_label("Quote").is_none());
}

#[test]
fn a_side_chat_goes_on_from_a_copy_of_the_conversation() {
    let (mut h, seen) = harness_with_fake(answered("The limit is two"));
    open_claude(&mut h);
    type_and_send(&mut h, "why");
    select_answer(&mut h, "The limit is two");
    press(&mut h, "Ask in side chat");
    h.get_by_label("Side chat");
    h.get_by_label("It knows what was said in “why”, which stays as it is.");
    type_and_send(&mut h, "which limit");
    type_and_send(&mut h, "and then");
    let seen = seen.lock().unwrap();
    assert_eq!((seen[1].session.as_deref(), seen[1].fork, seen[1].at.as_deref()), (Some("s1"), true, Some("m1")));
    assert!(seen[1].prompt.contains("The limit is two"));
    assert!(!seen[2].fork, "from then on it has a conversation of its own");
    let tabs = &h.state().claude.chats.tabs;
    assert_eq!((tabs[0].turns.len(), tabs[1].turns.len()), (1, 2));
}

/// A chat with the questions "one", "two" and "three".
fn three_questions() -> (Harness<'static, PdfCraftApp>, Arc<Mutex<Vec<TurnRequest>>>) {
    let (mut h, seen) = harness_with_fake(answered("ok"));
    open_claude(&mut h);
    for question in ["one", "two", "three"] {
        type_and_send(&mut h, question);
    }
    (h, seen)
}

/// Clicks the button `name` under question `turn`.
fn under(h: &mut Harness<'static, PdfCraftApp>, name: &str, turn: usize) {
    h.query_all_by_role_and_label(Role::Button, name).nth(turn).expect("a button under each question").click();
    h.run_steps(4);
}

fn questions(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    let chats = &h.state().claude.chats;
    chats.tabs[chats.active].turns.iter().map(|t| t.question.clone()).collect()
}

#[test]
fn rewind_puts_the_question_back_and_undo_brings_the_rest_back() {
    let (mut h, seen) = three_questions();
    h.state_mut().claude.input = "a draft".into();
    h.run_steps(2);
    under(&mut h, "Rewind to here", 1);
    assert_eq!((questions(&h), h.state().claude.input.as_str()), (vec!["one".to_owned()], "two"));
    press(&mut h, "Undo");
    assert_eq!((questions(&h).len(), h.state().claude.input.as_str()), (3, "a draft"));
    under(&mut h, "Rewind to here", 1);
    press(&mut h, "Send");
    wait_until(&mut h, |s| s.claude.running.is_none());
    h.run_steps(2);
    assert!(h.query_by_label("Undo").is_none(), "nothing to undo once it is sent");
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!((last.session.as_deref(), last.fork, last.at.as_deref()), (Some("s1"), true, Some("m1")));
}

#[test]
fn a_fork_leaves_the_first_chat_alone() {
    let (mut h, _) = three_questions();
    under(&mut h, "Fork from here", 2);
    assert_eq!((questions(&h), h.state().claude.input.as_str()), (vec!["one".to_owned(), "two".to_owned()], "three"));
    assert!(h.query_by_label("Undo").is_none(), "no text was replaced");
    let chats = &h.state().claude.chats;
    assert_eq!((chats.tabs.len(), chats.active, chats.tabs[0].turns.len()), (2, 1, 3));
    assert_ne!(chats.tabs[0].title, chats.tabs[1].title);
    // A fork that replaced a draft can be taken back.
    under(&mut h, "Fork from here", 0);
    press(&mut h, "Undo");
    let chats = &h.state().claude.chats;
    assert_eq!((chats.tabs.len(), chats.active, h.state().claude.input.as_str()), (2, 1, "three"));
}

#[test]
fn an_edited_question_replaces_what_came_after_it() {
    let (mut h, seen) = three_questions();
    under(&mut h, "Edit question", 1);
    keys(&mut h, " more");
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::MultilineTextInput, "Edit question").is_none());
    assert_eq!(questions(&h), ["one", "two", "three"], "Escape changes nothing");

    under(&mut h, "Edit question", 1);
    keys(&mut h, " more");
    // The toolbar has a Save of its own.
    h.query_all_by_role_and_label(Role::Button, "Save").max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
    h.run_steps(4);
    wait_until(&mut h, |s| s.claude.running.is_none());
    assert_eq!(questions(&h), ["one", "two more"]);
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!((last.session.as_deref(), last.fork, last.at.as_deref()), (Some("s1"), true, Some("m1")));

    under(&mut h, "Edit question", 0);
    h.key_press(egui::Key::Enter);
    wait_until(&mut h, |s| s.claude.chats.tabs[0].turns.len() == 1 && s.claude.running.is_none());
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!((last.session, last.fork), (None, false), "before the first question there is nothing to go on from");
}

#[test]
fn a_conversation_that_cannot_be_forked_is_told_what_was_said() {
    // No message id: an answer from a build that didn't note it.
    let (mut h, seen) = harness_with_fake(vec![TurnEvent::Session("s1".into()), TurnEvent::Done(Ok("the first answer".into()))]);
    open_claude(&mut h);
    type_and_send(&mut h, "one");
    type_and_send(&mut h, "two");
    under(&mut h, "Rewind to here", 1);
    press(&mut h, "Send");
    wait_until(&mut h, |s| s.claude.running.is_none());
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.session, None);
    assert!(last.prompt.contains("the first answer") && last.prompt.trim_end().ends_with("two"));
}

#[test]
fn going_back_waits_for_the_running_answer() {
    let (runner, _) = hanging(vec![TurnEvent::Delta("Hel".into())]);
    let mut h = build(temp_dir(), runner, None);
    open_claude(&mut h);
    send_and_let_stream(&mut h, "hi");
    for name in ["Fork from here", "Rewind to here", "Edit question"] {
        assert!(h.get_by_role_and_label(Role::Button, name).accesskit_node().is_disabled());
    }
}

#[test]
fn an_edited_question_keeps_its_pictures_and_takes_more() {
    let (mut h, seen) = harness_with_fake(answered("ok"));
    open_claude(&mut h);
    write(&mut h, "see ");
    paste_picture(&mut h);
    press(&mut h, "Send");
    wait_until(&mut h, |s| s.claude.running.is_none());
    h.run_steps(2);
    under(&mut h, "Edit question", 0);
    keys(&mut h, " and ");
    paste_picture(&mut h);
    assert!(h.state().claude.input.is_empty(), "the picture goes where the caret is");
    h.key_press(egui::Key::Enter);
    wait_until(&mut h, |s| s.claude.running.is_none() && s.claude.chats.tabs[0].turns[0].images.len() == 2);
    let turn = h.state().claude.chats.tabs[0].turns[0].clone();
    assert_eq!(turn.question, "see [Image 1] and [Image 2]");
    let prompt = seen.lock().unwrap().last().unwrap().prompt.clone();
    assert!(turn.images.iter().all(|p| prompt.contains(&p.png.display().to_string())));
}
