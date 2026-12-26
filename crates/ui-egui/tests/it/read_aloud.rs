//! Real-shell controls with injected audio: tests must never speak a document automatically.
use crate::control::new_app;
use egui_kittest::{Harness, kittest::Queryable};
use pdfcraft_platform::speech::{Backend, Chunk, Options, Player, State, Voice};
use pdfcraft_ui_egui::PdfCraftApp;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PDF:&[u8]=b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 100] >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n4 0 obj << /Length 33 >> stream\nBT /F1 12 Tf 20 50 Td (Hello) Tj ET\nendstream endobj\n5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";

struct Fake(Arc<Mutex<Vec<String>>>);
impl Backend for Fake {
    /// Expose deterministic English/Italian voices without querying native services.
    fn voices(&mut self) -> Result<Vec<Voice>, String> {
        self.0.lock().unwrap().push("voices".into());
        Ok(vec![
            Voice { id: "fake".into(), name: "Test voice".into(), language: "en-US".into() },
            Voice { id: "fake-it".into(), name: "Test Italian voice".into(), language: "it-IT".into() },
        ])
    }
    /// Record synthetic text and the selected voice instead of producing audio.
    fn start(&mut self, text: &str, options: &Options) -> Result<(), String> {
        self.0.lock().unwrap().push(text.into());
        if let Some(voice) = &options.voice {
            self.0.lock().unwrap().push(format!("voice={voice}"));
        }
        Ok(())
    }
    /// Record the UI pause request for assertions.
    fn pause(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().push("pause".into());
        Ok(())
    }
    /// Record the UI resume request without replaying text.
    fn resume(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().push("resume".into());
        Ok(())
    }
    /// Record playback cancellation without touching an audio device.
    fn stop(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().push("stop".into());
        Ok(())
    }
    /// Keep the fake chunk active until the test explicitly stops it.
    fn finished(&mut self) -> Result<bool, String> {
        Ok(false)
    }
}

/// Verify interface language does not override the explicitly selected speech voice.
#[test]
fn read_aloud_voice_language_is_independent_of_english_or_italian_interface() {
    for (language, voice, button) in [("it", "fake", "Leggi ad alta voce"), ("en", "fake-it", "Read out loud")] {
        if language == "it" && crate::support::skip_without_catalogs("Italian read-aloud voice case") {
            continue;
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let backend = log.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            let mut app = new_app();
            app.set_option(&cc.egui_ctx, "language", language).unwrap();
            app.open_bytes(&cc.egui_ctx, "voice.pdf", None, PDF.to_vec()).unwrap();
            app.read_aloud.player = Player::with_backend(Box::new(Fake(backend.clone())));
            app.read_aloud.options.voice = Some(voice.into());
            app
        });
        let ctx = h.ctx.clone();
        assert!(h.state_mut().execute(&ctx, "a11y.read_aloud"));
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
        wait(&mut h, State::Speaking);
        assert!(log.lock().unwrap().contains(&format!("voice={voice}")));
        assert!(log.lock().unwrap().contains(&"Hello".into()));
        h.state_mut().stop_read_aloud();
        wait(&mut h, State::Idle);
        assert!(!h.state().session.get(h.state().active_ids().unwrap().1).unwrap().dirty);
    }
}

/// Drive UI frames until the expected speech state appears, with a five-second deadline.
fn wait(h: &mut Harness<'static, PdfCraftApp>, state: State) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        h.run_steps(2);
        if h.state().read_aloud.player.status().state == state {
            break;
        }
        assert!(Instant::now() < until, "{:?}", h.state().read_aloud.player.status());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The dialog reflects the player's current failure rather than keeping a copy after recovery.
#[test]
fn read_aloud_dialog_drops_a_recovered_player_error() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "voice.pdf", None, PDF.to_vec()).unwrap();
        app.read_aloud.player = Player::with_backend(Box::new(Fake(log.clone())));
        app.read_aloud.options.voice = Some("missing".into());
        app
    });
    h.state_mut().open_read_aloud();
    h.state_mut().start_read_aloud(1, 1).unwrap();
    wait(&mut h, State::Error);
    h.run_steps(4);
    let error = "the selected voice is not installed";
    h.get_by_label(error);

    // Advance the player directly to apply a successful start independently of the UI's
    // transient local error. This makes the status transition deterministic.
    h.state_mut().read_aloud.player.start(vec![Chunk { page: 1, text: "Hello".into() }], Options::default()).unwrap();
    wait(&mut h, State::Speaking);
    h.run_steps(4);
    assert!(h.query_by_label(error).is_none());
}

/// Verify dialog playback controls preserve document bytes and closing the source stops speech.
#[test]
fn read_aloud_shell_controls_preserve_the_pdf_and_close_stops_audio() {
    let shot = std::env::var_os("PDFCRAFT_SPEECH_SHOT");
    let _gpu = shot.as_ref().map(|_| super::gpu());
    let log = Arc::new(Mutex::new(Vec::new()));
    let backend = log.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "voice.pdf", None, PDF.to_vec()).unwrap();
        app.read_aloud.player = Player::with_backend(Box::new(Fake(backend.clone())));
        app
    });
    h.run_steps(3);
    let id = h.state().active_ids().unwrap().1;
    let bytes = h.state().session.get(id).unwrap().bytes.clone();
    assert!(log.lock().unwrap().is_empty());
    let ctx = h.ctx.clone();
    assert!(h.state_mut().execute(&ctx, "a11y.read_aloud"));
    h.run_steps(4);
    h.get_by_label("Voice");
    h.get_by_label("Speed");
    if let Some(path) = shot {
        h.render().unwrap().save(path).unwrap();
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Read out loud").click();
    wait(&mut h, State::Speaking);
    assert!(log.lock().unwrap().contains(&"Hello".into()));
    h.get_by_label("Pause").click();
    wait(&mut h, State::Paused);
    h.get_by_label("Resume").click();
    wait(&mut h, State::Speaking);
    assert_eq!(log.lock().unwrap().iter().filter(|s| s.as_str() == "Hello").count(), 1);
    assert!(Arc::ptr_eq(&bytes, &h.state().session.get(id).unwrap().bytes));
    assert!(!h.state().session.get(id).unwrap().dirty);
    h.get_by_label("Stop").click();
    wait(&mut h, State::Idle);
    h.state_mut().start_read_aloud(1, 1).unwrap();
    wait(&mut h, State::Speaking);
    h.state_mut().close_tab(0);
    wait(&mut h, State::Idle);
}

/// Reject invalid 1-based page ranges before the injected backend is called.
#[test]
fn read_aloud_bad_ranges_do_not_start_audio() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut app = new_app();
    app.open_bytes(&egui::Context::default(), "voice.pdf", None, PDF.to_vec()).unwrap();
    app.read_aloud.player = Player::with_backend(Box::new(Fake(log.clone())));
    for (first, last) in [(0, 1), (2, 1), (1, 2), (1, usize::MAX)] {
        assert!(app.start_read_aloud(first, last).is_err());
    }
    assert!(log.lock().unwrap().is_empty());
}

/// Source switches and edits cancel speech through app logic, including while its dialog is hidden.
#[test]
fn read_aloud_source_switch_and_edit_stop_hidden_playback() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let backend = log.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.open_bytes(&cc.egui_ctx, "first.pdf", None, PDF.to_vec()).unwrap();
        app.read_aloud.player = Player::with_backend(Box::new(Fake(backend.clone())));
        app
    });
    h.state_mut().start_read_aloud(1, 1).unwrap();
    wait(&mut h, State::Speaking);
    assert!(!h.state().read_aloud.open);
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "second.pdf", None, PDF.to_vec()).unwrap();
    wait(&mut h, State::Idle);
    h.state_mut().start_read_aloud(1, 1).unwrap();
    wait(&mut h, State::Speaking);
    let id = h.state().active_ids().unwrap().1;
    h.state_mut().session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    wait(&mut h, State::Idle);
    assert_eq!(log.lock().unwrap().iter().filter(|s| s.as_str() == "Hello").count(), 2);
}

/// Split views retain speech when closing a source view selects a different document.
/// A voice-discovery command sent after the UI poll synchronizes with the speech
/// worker, so stale Speaking status cannot hide an erroneous earlier Stop.
#[test]
fn read_aloud_split_view_close_keeps_audio_until_the_last_source_tab() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let backend = log.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.open_bytes(&cc.egui_ctx, "split-voice.pdf", None, PDF.to_vec()).unwrap();
        app.open_bytes(&cc.egui_ctx, "other.pdf", None, PDF.to_vec()).unwrap();
        app.active = Some(0);
        app.read_aloud.player = Player::with_backend(Box::new(Fake(backend.clone())));
        app
    });
    h.run_steps(3);
    let id = h.state().active_ids().unwrap().1;
    let other = h.state().views[1].id;
    let ctx = h.ctx.clone();
    h.state_mut().split_tab(&ctx, 0, false);
    assert_eq!(h.state().views.len(), 3);
    // Speak from the main-pane view; the other main tab will come forward on close.
    h.state_mut().active = Some(0);
    h.run_steps(2);
    assert_eq!(h.state().active_ids().unwrap().1, id);
    h.state_mut().start_read_aloud(1, 1).unwrap();
    wait(&mut h, State::Speaking);
    let count = |event: &str| log.lock().unwrap().iter().filter(|s| s.as_str() == event).count();
    let stops = count("stop");
    let voices = count("voices");
    h.state_mut().close_tab(0);
    h.run_steps(4);
    assert_eq!(h.state().active_ids().unwrap().1, other);
    assert!(h.state().session.get(id).is_some());
    // Both worker commands use the same FIFO; a voice discovery queued after
    // the close/poll must be processed after any intervening Stop.
    h.state_mut().read_aloud.player.refresh_voices().unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    while count("voices") <= voices {
        assert!(Instant::now() < until, "speech worker did not process synchronization command");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(count("stop"), stops, "closing one source view must not queue Stop");
    assert_eq!(h.state().read_aloud.player.status().state, State::Speaking);
    let remaining = h.state().views.iter().position(|v| v.id == id).unwrap();
    // Returning to the surviving source is not an explicit switch away from it.
    let voices = count("voices");
    h.state_mut().active = Some(remaining);
    h.run_steps(4);
    h.state_mut().read_aloud.player.refresh_voices().unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    while count("voices") <= voices {
        assert!(Instant::now() < until, "speech worker did not process synchronization command");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(count("stop"), stops);
    assert_eq!(h.state().read_aloud.player.status().state, State::Speaking);
    h.state_mut().close_tab(remaining);
    wait(&mut h, State::Idle);
    assert!(h.state().session.get(id).is_none());
    assert!(count("stop") > stops);
    assert_eq!(count("Hello"), 1);
}
