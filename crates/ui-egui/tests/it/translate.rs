//! Translate on selected text, through the interface, with a stand-in for a local model's server.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use pdfcraft_ui_egui::PdfCraftApp;

use crate::control::scroll_list_to;
use crate::preferences::{click, preferences_shown, type_into};
use crate::support::{RecordingClipboard, wait_until};
use crate::text_select::{harness_clip, readable_zoom, two_lines};

type H = Harness<'static, PdfCraftApp>;

/// A server with one model, which answers every translation with the language it was asked for:
/// "to Bangla", "to English"; the model "wordy" adds a page of text. Returns its address and the requests it got.
fn model_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (mut got, mut buf) = (Vec::new(), [0; 8192]);
            let request = loop {
                let n = stream.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).into_owned();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else { continue };
                let length = head.to_lowercase().split("content-length: ").nth(1).map_or(0, |l| l.lines().next().unwrap().parse().unwrap());
                if n == 0 || sent.len() >= length {
                    break text;
                }
            };
            let body = if request.starts_with("GET") {
                serde_json::json!({ "data": [{ "id": "small-model" }] })
            } else {
                let target = request.split("marker lines into ").nth(1).and_then(|rest| rest.split('.').next()).unwrap();
                let more = if request.contains("wordy") { " and on".repeat(1000) } else { String::new() };
                serde_json::json!({ "choices": [{ "finish_reason": "stop", "message": { "content": format!("en\nto {target}{more}") } }] })
            }
            .to_string();
            log.lock().unwrap().push(request);
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .unwrap();
        }
    });
    (address, seen)
}

fn shows(h: &H, text: &str) -> bool {
    h.query_all_by(|node| !node.is_hidden() && (node.label().as_deref() == Some(text) || node.value().as_deref() == Some(text))).next().is_some()
}

/// The texts egui paints when two widgets share an id in one pass.
fn id_clashes(h: &H) -> Vec<String> {
    fn texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, out)),
            egui::Shape::Text(t) if t.galley.text().contains(" use of ") => out.push(t.galley.text().to_string()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut out));
    out
}

fn wait_to_see(h: &mut H, text: &str) {
    for _ in 0..200 {
        h.run_steps(1);
        assert_eq!(id_clashes(h), Vec::<String>::new(), "egui paints its id warning over the popup");
        if shows(h, text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("{text:?} never showed");
}

fn pick_language(h: &mut H, list: &str, language: &str) {
    click(h, list);
    scroll_list_to(h, language);
    click(h, language);
}

fn double_click(h: &mut H, at: Pos2) {
    for pressed in [true, false, true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn the_first_translate_opens_its_settings_and_then_translates() {
    let (address, seen) = model_server();
    let clipboard = RecordingClipboard::default();
    let (mut h, at) = harness_clip(two_lines(), clipboard.clone(), readable_zoom);
    double_click(&mut h, at);
    h.get_by_label("Translate").click();
    h.run_steps(5);
    assert!(preferences_shown(&h), "nothing is set up yet, so the settings come first");
    assert!(seen.lock().unwrap().is_empty());
    let row = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Address").rect();
    assert!(row.is_positive() && h.ctx.content_rect().contains_rect(row), "the window opens at the page asked for: {row:?}");

    type_into(&mut h, "Address", &address);
    pick_language(&mut h, "Your language", "Bangla");
    click(&mut h, "Test translation");
    wait_to_see(&mut h, "It works: “Good morning” → “to Bangla”");
    wait_to_see(&mut h, "small-model · the text stays on this computer");
    assert!(!seen.lock().unwrap().iter().any(|r| r.contains("quick")), "a test sends none of the document's text");
    click(&mut h, "OK");

    wait_to_see(&mut h, "to Bangla");
    wait_to_see(&mut h, "English (detected)");
    wait_to_see(&mut h, "by local model");
    let asked = seen.lock().unwrap().last().unwrap().clone();
    assert!(asked.contains("small-model") && asked.contains("<<<TEXT\\nquick\\nTEXT>>>"), "{asked}");

    pick_language(&mut h, "Translate into", "Arabic");
    wait_to_see(&mut h, "to Arabic");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Dialog, "Translation").is_some());
    h.get_by_label("Copy").click();
    h.run_steps(3);
    assert_eq!(clipboard.copied().as_deref(), Some("to Arabic"));

    click(&mut h, "Settings");
    assert!(preferences_shown(&h), "a working translation can change its settings too");
    let before = seen.lock().unwrap().len();
    click(&mut h, "OK");
    wait_to_see(&mut h, "to Arabic");
    assert!(seen.lock().unwrap().len() > before, "the same words are translated again with the settings as they are now");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Dialog, "Translation").is_none(), "Escape closes the popup");
    assert_eq!(h.state().views[0].selected_text().as_deref(), Some("quick"), "the words stay selected");
}

#[test]
fn a_translator_that_does_not_answer_says_so_and_can_be_tried_again() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (mut h, at) = harness_clip(two_lines(), RecordingClipboard::default(), readable_zoom);
    h.state_mut().open_preferences();
    h.run_steps(4);
    click(&mut h, "Translate");
    type_into(&mut h, "Address", &format!("http://{closed}"));
    type_into(&mut h, "Model", "small-model");
    click(&mut h, "OK");
    wait_until(&mut h, "Preferences to close", |app| !app.render_pending());
    double_click(&mut h, at);
    h.get_by_label("Translate").click();
    wait_to_see(&mut h, "Try again");
    assert!(shows(&h, "Settings") && !shows(&h, "Copied"));
}

#[test]
fn a_long_translation_scrolls_and_leaves_the_buttons_whole() {
    let (address, _) = model_server();
    let (mut h, at) = harness_clip(two_lines(), RecordingClipboard::default(), readable_zoom);
    h.state_mut().open_preferences();
    h.run_steps(4);
    click(&mut h, "Translate");
    type_into(&mut h, "Address", &address);
    type_into(&mut h, "Model", "wordy");
    let whole = h.get_by_label("OK").rect().height();
    click(&mut h, "OK");
    double_click(&mut h, at);
    h.get_by_label("Translate").click();
    wait_to_see(&mut h, "Copy");
    h.run_steps(5);
    let popup = h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Translation").rect();
    let close = h.get_by_role_and_label(egui::accesskit::Role::Button, "Close").rect();
    assert!(popup.contains_rect(close) && close.height() > whole * 0.9, "{close:?} in {popup:?}");
}

#[test]
fn the_popup_closes_when_another_document_comes_to_the_front() {
    let (address, _) = model_server();
    let (mut h, at) = harness_clip(two_lines(), RecordingClipboard::default(), readable_zoom);
    h.state_mut().open_preferences();
    h.run_steps(4);
    click(&mut h, "Translate");
    type_into(&mut h, "Address", &address);
    type_into(&mut h, "Model", "small-model");
    click(&mut h, "OK");
    double_click(&mut h, at);
    h.get_by_label("Translate").click();
    wait_to_see(&mut h, "Copy");
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, two_lines()).unwrap();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Dialog, "Translation").is_none(), "it belongs to the first document");
}

#[test]
fn every_interface_language_can_be_translated_into() {
    let missing: Vec<_> =
        pdfcraft_ui_egui::i18n::LANGUAGES.iter().filter(|l| pdfcraft_engine::translate::language(l.code).is_none()).map(|l| l.code).collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn opening_preferences_closes_the_popup() {
    let (address, _) = model_server();
    let (mut h, at) = harness_clip(two_lines(), RecordingClipboard::default(), readable_zoom);
    h.state_mut().open_preferences();
    h.run_steps(4);
    click(&mut h, "Translate");
    type_into(&mut h, "Address", &address);
    type_into(&mut h, "Model", "small-model");
    click(&mut h, "OK");
    double_click(&mut h, at);
    h.get_by_label("Translate").click();
    wait_to_see(&mut h, "by local model");
    h.state_mut().open_preferences();
    h.run_steps(4);
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!preferences_shown(&h));
    assert!(!shows(&h, "by local model"), "an answer never shows beside settings changed since");
}
