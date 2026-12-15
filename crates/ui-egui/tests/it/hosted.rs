//! The window's own room (increment 1.24): `room_tick` serves a loopback socket and publishes the
//! base through the cabinet's HTTP callback, while the same app without a room stays single-user.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use egui_kittest::Harness;
use pdfcraft_collab_adapter::{
    AccessWire, HostConfig, HostedReplica, HostedRoom, Mark, PdfChange, PeerMessage, Publication, RoomMessage, StyleOverride,
};
use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
use pdfcraft_ui_egui::PdfCraftApp;

/// A cabinet endpoint on loopback: one connection, one prepared answer, and the callback body it
/// read. The request is read before the answer is written, so the test sees the record.
fn cabinet_stub(status: u16, body: &'static str) -> (SocketAddr, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the cabinet stub listens");
    let address = listener.local_addr().expect("the stub has an address");
    let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::default();
    let recorded = Arc::clone(&seen);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the stub accepts");
        let request = read_request(&mut stream);
        if let Ok(value) = serde_json::from_slice(&request) {
            recorded.lock().expect("the stub's record opens").push(value);
        }
        let response =
            format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(response.as_bytes()).expect("the stub answers");
    });
    (address, seen)
}

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(split) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..split]);
            let length =
                head.lines().find_map(|line| line.strip_prefix("Content-Length:").and_then(|value| value.trim().parse::<usize>().ok())).unwrap_or(0);
            if buffer.len() >= split + 4 + length {
                return buffer[split + 4..split + 4 + length].to_vec();
            }
        }
        let read = stream.read(&mut chunk).expect("the request arrives");
        if read == 0 {
            return Vec::new();
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

/// One participant dialled to the window's room, speaking the socket's length-prefixed frames.
struct Client {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl Client {
    fn connect(addr: SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).expect("the participant dials the window's room");
        stream.set_nonblocking(true).expect("the participant reads without blocking");
        Self { stream, buffer: Vec::new() }
    }

    fn write(&mut self, message: &PeerMessage) {
        let body = serde_json::to_vec(message).expect("the message writes");
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&u32::try_from(body.len()).expect("the frame fits").to_be_bytes());
        frame.extend_from_slice(&body);
        self.stream.write_all(&frame).expect("the frame is dialled");
    }

    fn next(&mut self) -> Option<RoomMessage> {
        let mut chunk = [0u8; 8 * 1024];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => break,
                Err(_) => return None,
            }
        }
        if self.buffer.len() < 4 {
            return None;
        }
        let len = u32::from_be_bytes([self.buffer[0], self.buffer[1], self.buffer[2], self.buffer[3]]) as usize;
        if self.buffer.len() < 4 + len {
            return None;
        }
        let body: Vec<u8> = self.buffer[4..4 + len].to_vec();
        self.buffer.drain(..4 + len);
        serde_json::from_slice(&body).ok()
    }
}

fn note() -> PdfChange {
    PdfChange::AddAnnotation {
        name: "hello".to_owned(),
        page: 0,
        mark: Mark::Note { at: [40.0, 150.0], icon: pdfcraft_engine::NoteIcon::Comment },
        style: StyleOverride::default(),
        contents: "hello".to_owned(),
        author: "bo".to_owned(),
    }
}

/// The window's ordinary "add a sticky note" edit.
fn note_edit(contents: &str, author: &str) -> Edit {
    let shape = Shape::Note { at: [40.0, 150.0], icon: NoteIcon::Comment };
    Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: contents.to_owned(), author: author.to_owned() })
}

/// Drive the window's frames until `done` holds: the room's worker answers on its own thread, so
/// a state change reaches the window on a later frame, never inside the click that asked for it.
fn frames_until(h: &mut Harness<'_, PdfCraftApp>, mut done: impl FnMut(&PdfCraftApp) -> bool) -> bool {
    for _ in 0..400 {
        h.run_steps(1);
        if done(h.state()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

/// A data folder no other test uses, so a re-run never reopens another run's room.
fn data_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_nanos()).unwrap_or_default();
    std::env::temp_dir().join(format!("pdfcraft-hosted-{tag}-{}-{nanos}", std::process::id()))
}

#[test]
fn room_tick_serves_the_window_room_and_its_commit_reaches_the_cabinet() {
    let (cabinet, seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
    let bytes = crate::support::fixtures::pdf_pages(1);
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().expect("the loopback address parses"),
        file: "file-1".to_owned(),
        data_dir: data_dir("tick"),
        cabinet_url: format!("http://{cabinet}/cabinet/commit"),
        cabinet_token: Some("token-1".to_owned()),
    };
    let room = HostedRoom::open(&config, bytes.clone()).expect("the window's room opens");
    let address = room.address();
    let replica = HostedReplica::new(room).expect("the window's edit path binds to its room");

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "hosted.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_hosted_room(replica);
        app
    });
    h.run_steps(1);
    assert_eq!(h.state().views[0].hosted_address(), Some(address), "the window hosts the room it was handed");

    // A participant's join is answered by `room_tick`'s pump, not by the test's own loop.
    let mut bo = Client::connect(address);
    bo.write(&PeerMessage::Join);
    let mut joined = None;
    for _ in 0..100 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(1));
        if let Some(answer) = bo.next() {
            joined = Some(answer);
            break;
        }
    }
    let Some(RoomMessage::Joined { version, base, .. }) = joined else {
        panic!("the join is answered by the window's frames");
    };
    assert_eq!(version, 0, "the room starts from the document the window opened");
    assert!(base.starts_with("JVBERi0"), "the base is the document, base64");

    bo.write(&PeerMessage::Submit { actor: "bo".to_owned(), access: AccessWire::Edit, change: note().to_value() });
    let mut accepted = None;
    for _ in 0..100 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(1));
        if let Some(answer) = bo.next() {
            accepted = Some(answer);
            break;
        }
    }
    assert!(matches!(accepted, Some(RoomMessage::Accepted { version: 1, .. })), "the participant's edit is accepted by the window's loop");
    bo.write(&PeerMessage::Commit);
    let mut published = None;
    for _ in 0..200 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(1));
        if let Some(answer) = bo.next() {
            published = Some(answer);
            break;
        }
    }
    assert!(
        matches!(published, Some(RoomMessage::Published { answer: Publication::Committed { version: 1, .. } })),
        "the commit is published through the cabinet's callback from the window's frame"
    );
    assert_eq!(seen.lock().expect("the stub's record opens").len(), 1, "the window published one base");
    assert!(
        frames_until(&mut h, |app| app.views[0].hosted_room().map(HostedReplica::version) == Some(1)),
        "the window's room counts the accepted version"
    );
}

#[test]
fn a_window_without_a_room_stays_single_user() {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "plain.pdf", None, crate::support::fixtures::pdf_pages(1)).unwrap();
        app
    });
    h.run_steps(4);
    let view = &h.state().views[0];
    assert!(view.hosted_room().is_none() && view.hosted_address().is_none(), "no room is opened without one attached");
    assert!(view.replica().is_none(), "and no edit path joined a session");
    assert!(view.save_conflict().is_none(), "nothing to show from a cabinet");
}

/// The window's own edit goes into the room it hosts: the loop accepts it, the window shows it, and
/// the connected peer receives the broadcast the room would send for anybody else's change.
#[test]
fn a_window_edit_goes_through_the_hosted_room_and_reaches_the_peer() {
    let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
    let bytes = crate::support::fixtures::pdf_pages(1);
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().expect("the loopback address parses"),
        file: "file-1".to_owned(),
        data_dir: data_dir("local-edit"),
        cabinet_url: format!("http://{cabinet}/cabinet/commit"),
        cabinet_token: None,
    };
    let room = HostedRoom::open(&config, bytes.clone()).expect("the window's room opens");
    let address = room.address();
    let replica = HostedReplica::new(room).expect("the window's edit path binds to its room");
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "hosted.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_hosted_room(replica);
        app
    });
    h.run_steps(1);

    let mut bo = Client::connect(address);
    bo.write(&PeerMessage::Join);
    for _ in 0..100 {
        h.run_steps(1);
        if bo.next().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, note_edit("from the window", "Ada")), "the hosted room takes the window's edit");
    let id = h.state().views[0].id;
    let document = h.state().session.get(id).expect("the window's document");
    assert_eq!(document.info.annotations.len(), 1, "the window shows the note it sent");
    assert_eq!(document.info.annotations[0].contents.as_deref(), Some("from the window"));

    let mut applied = None;
    for _ in 0..100 {
        h.run_steps(1);
        if let Some(message) = bo.next() {
            applied = Some(message);
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let Some(RoomMessage::Applied { version, change }) = applied else {
        panic!("the peer receives the window's accepted change");
    };
    assert_eq!(version, 1, "the window's edit is the room's first version");
    assert!(change["nm"].as_str().is_some_and(|name| name.starts_with("host-c")), "the room names the window's comment");
    assert!(frames_until(&mut h, |app| app.views[0].hosted_room().map(HostedReplica::version) == Some(1)), "the worker reports the accepted version");
}

/// A peer's edit reaches the serving window: the room applies it, the pump queues it, and the
/// window's own poll hands the edit to the document without the window submitting anything.
#[test]
fn a_peers_edit_reaches_the_window_through_the_hosted_room() {
    let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
    let bytes = crate::support::fixtures::pdf_pages(1);
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().expect("the loopback address parses"),
        file: "file-1".to_owned(),
        data_dir: data_dir("remote-edit"),
        cabinet_url: format!("http://{cabinet}/cabinet/commit"),
        cabinet_token: None,
    };
    let room = HostedRoom::open(&config, bytes.clone()).expect("the window's room opens");
    let address = room.address();
    let replica = HostedReplica::new(room).expect("the window's edit path binds to its room");
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "hosted.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_hosted_room(replica);
        app
    });
    h.run_steps(1);

    let mut bo = Client::connect(address);
    bo.write(&PeerMessage::Join);
    for _ in 0..100 {
        h.run_steps(1);
        if bo.next().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    bo.write(&PeerMessage::Submit { actor: "bo".to_owned(), access: AccessWire::Edit, change: note().to_value() });
    let mut accepted = false;
    for _ in 0..100 {
        h.run_steps(1);
        if let Some(RoomMessage::Accepted { version: 1, .. }) = bo.next() {
            accepted = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(accepted, "the peer's note is accepted by the window's room");

    let id = h.state().views[0].id;
    let mut shown = false;
    for _ in 0..100 {
        h.run_steps(1);
        let annotations = h.state().session.get(id).map(|document| document.info.annotations.len()).unwrap_or(0);
        if annotations == 1 {
            shown = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(shown, "the window shows the peer's note on its own poll cadence");
    let document = h.state().session.get(id).expect("the window's document");
    assert_eq!(document.info.annotations[0].contents.as_deref(), Some("hello"));
    assert_eq!(document.info.annotations[0].author.as_deref(), Some("bo"));
}

/// File › Save in the hosted window is the room's commit (increment 1.26): the cabinet receives
/// the base once, the document is marked saved, and no picker opens and no file is written.
#[test]
fn a_hosted_window_save_commits_the_room_and_writes_no_file() {
    let (cabinet, seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
    let bytes = crate::support::fixtures::pdf_pages(1);
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().expect("the loopback address parses"),
        file: "file-1".to_owned(),
        data_dir: data_dir("save"),
        cabinet_url: format!("http://{cabinet}/cabinet/commit"),
        cabinet_token: None,
    };
    let room = HostedRoom::open(&config, bytes.clone()).expect("the window's room opens");
    let replica = HostedReplica::new(room).expect("the window's edit path binds to its room");
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::new());
    let scripted = std::sync::Arc::clone(&files);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host_with_files(scripted));
        app.open_bytes(&egui::Context::default(), "hosted.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_hosted_room(replica);
        app
    });
    h.run_steps(1);
    let ctx = h.ctx.clone();
    let id = h.state().views[0].id;
    assert!(h.state_mut().apply_edit(&ctx, note_edit("save me", "Ada")), "the room takes the window's edit");
    assert!(h.state().session.get(id).expect("the document").dirty, "the window has unsaved work");

    // The click queues the commit on the room's worker and returns, so the window keeps drawing
    // while the cabinet answers (increment 1.27).
    assert!(!h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace), "the room's commit is queued, not run in the click");
    assert!(h.state().session.get(id).expect("the document").dirty, "the document stays dirty until the receipt");
    assert!(frames_until(&mut h, |app| app.session.get(id).is_some_and(|document| !document.dirty)), "an accepted commit marks the document saved");
    assert!(files.requests().is_empty(), "a hosted Save opens no picker and writes no file");
    let seen = seen.lock().expect("the stub's record opens");
    assert_eq!(seen.len(), 1, "one callback for the Save");
    assert_eq!(seen[0]["fileId"], "file-1");
    assert_eq!(seen[0]["version"], 1, "the room's first version");
    assert_eq!(h.state().views[0].hosted_room().map(HostedReplica::version), Some(1));
    assert_eq!(h.state().views[0].save_conflict(), None);
}

/// A Save with the cabinet unreachable stays the room's refusal (increment 1.26): the window keeps
/// the document dirty, queues the base for the room's retry and writes no file.
#[test]
fn a_hosted_window_save_offline_keeps_the_document_dirty_and_writes_no_file() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port is found");
    let cabinet = listener.local_addr().expect("the address reads");
    drop(listener);
    let bytes = crate::support::fixtures::pdf_pages(1);
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().expect("the loopback address parses"),
        file: "file-1".to_owned(),
        data_dir: data_dir("save-offline"),
        cabinet_url: format!("http://{cabinet}/cabinet/commit"),
        cabinet_token: None,
    };
    let room = HostedRoom::open(&config, bytes.clone()).expect("the window's room opens");
    let replica = HostedReplica::new(room).expect("the window's edit path binds to its room");
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::new());
    let scripted = std::sync::Arc::clone(&files);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host_with_files(scripted));
        app.open_bytes(&egui::Context::default(), "hosted.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_hosted_room(replica);
        app
    });
    h.run_steps(1);
    let ctx = h.ctx.clone();
    let id = h.state().views[0].id;
    assert!(h.state_mut().apply_edit(&ctx, note_edit("offline", "Ada")), "the room takes the edit with no cabinet");

    assert!(!h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace), "the room's commit is queued, not run in the click");
    // The worker tries the cabinet and refuses; the refusal arrives as a notice and the base
    // stays queued, so the window never falls back to a file write.
    assert!(frames_until(&mut h, |app| app.views[0].hosted_room().is_some_and(HostedReplica::pending)), "the base waits for the room's retry");
    assert!(h.state().session.get(id).expect("the document").dirty, "the room stays dirty");
    assert!(files.requests().is_empty(), "the refusal never falls back to a file write");
    assert_eq!(h.state().views[0].save_conflict(), None, "an unreachable cabinet is not a 409");
}

// ── increment 1.29: the page's own room in `room_tick` ─────────────────────

/// A cabinet that answers like the contract: an accepted commit becomes the copy it holds, and a
/// commit that names another etag is stale. Records every request for the assertion.
#[derive(Clone, Default)]
struct PageCabinet {
    held: Arc<std::sync::Mutex<Option<pdfcraft_collab_adapter::Committed>>>,
    received: Arc<std::sync::Mutex<Vec<pdfcraft_collab_adapter::CommitRequest>>>,
}

impl PageCabinet {
    fn accepted(&self) -> Vec<pdfcraft_collab_adapter::CommitRequest> {
        self.received.lock().expect("the page cabinet's lock").clone()
    }
}

impl pdfcraft_collab_adapter::Cabinet for PageCabinet {
    fn commit(
        &mut self,
        request: &pdfcraft_collab_adapter::CommitRequest,
    ) -> Result<pdfcraft_collab_adapter::Committed, pdfcraft_collab_adapter::CabinetError> {
        let mut held = self.held.lock().expect("the page cabinet's lock");
        let actual = held.as_ref().map(|committed| committed.etag.clone());
        if actual.as_deref() != request.expected.as_deref() {
            return Err(pdfcraft_collab_adapter::CabinetError::Stale { expected: request.expected.clone(), actual: actual.unwrap_or_default() });
        }
        self.received.lock().expect("the page cabinet's lock").push(request.clone());
        let committed = pdfcraft_collab_adapter::Committed { version: request.version, etag: pdfcraft_collab_adapter::sha256(&request.bytes) };
        *held = Some(committed.clone());
        Ok(committed)
    }
}

/// The page's room in the app's `room_tick` (increment 1.29): the window's own edit is submitted
/// through the page bridge and reaches the participant, a participant's edit becomes the window
/// edit that shows it, and a Save is the room's commit rather than a file write.
#[test]
fn room_tick_drives_the_page_room_and_its_commit_reaches_the_cabinet() {
    use pdfcraft_collab_adapter::{BridgeRoom, Cabinet, PageReplica, RoomLoop, Seed};

    let cabinet = PageCabinet::default();
    let bytes = crate::support::fixtures::pdf_pages(1);
    let dir = data_dir("page-room");
    let seed = Seed { bytes: bytes.clone(), etag: None, cabinet_version: None };
    let room = RoomLoop::open(Box::new(cabinet.clone()) as Box<dyn Cabinet>, "file-1", &dir, Some(seed)).expect("the page's room opens");
    let mut replica = PageReplica::new(BridgeRoom::new(room), "file-1", "page").expect("the page's window binds");
    let participant = replica.attach();

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "page.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_page_room(replica);
        app
    });
    h.run_steps(1);
    assert!(h.state().views[0].page_room().is_some(), "the app serves the page's own room");

    // The participant joins through the bridge, answered by the app's room tick.
    participant.join().expect("the participant's join is written");
    let mut joined = None;
    for _ in 0..200 {
        h.run_steps(1);
        if let Some(answer) = participant.receive(Duration::from_millis(1)) {
            joined = Some(answer);
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(joined, Some(RoomMessage::Joined { version: 0, .. })), "the join is answered from the window's frame");

    // The window's own edit goes into the room and the participant receives the broadcast.
    let ctx = h.ctx.clone();
    let id = h.state().views[0].id;
    assert!(h.state_mut().apply_edit(&ctx, note_edit("from the page", "Ada")), "the page's room takes the window's edit");
    let mut applied = None;
    for _ in 0..200 {
        h.run_steps(1);
        if let Some(answer) = participant.receive(Duration::from_millis(1)) {
            applied = Some(answer);
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(applied, Some(RoomMessage::Applied { version: 1, .. })), "the participant receives the page's edit");
    assert_eq!(h.state().session.get(id).expect("the window's document").info.annotations.len(), 1);

    // The participant's edit becomes the window edit that shows it.
    participant.submit("bo", pdfcraft_collab_adapter::Access::Edit, &note()).expect("the participant's edit is written");
    let mut shown = false;
    for _ in 0..300 {
        h.run_steps(1);
        if h.state().session.get(id).is_some_and(|document| document.info.annotations.len() == 2) {
            shown = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(shown, "the participant's note reaches the window on the room's cadence");

    // File › Save is the room's commit: queued, then published through the cabinet's callback.
    assert!(!h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace), "the page's Save is queued, not run in the click");
    assert!(frames_until(&mut h, |app| app.session.get(id).is_some_and(|document| !document.dirty)), "the room's receipt marks the document saved");
    assert_eq!(cabinet.accepted().len(), 1, "the cabinet took the page room's base");
}

/// A page's cabinet is a `fetch`: it cannot answer inside the click, and the answer to the queued
/// commit arrives when the room retries — as the publication the tick reports, not as a second
/// commit receipt. File › Save must still finish there: the document goes clean, the notice names
/// what the cabinet took, and no second base is sent (increment 1.41).
#[test]
fn a_page_rooms_save_finishes_when_its_cabinet_answers_on_the_retry() {
    use pdfcraft_collab_adapter::{BridgeRoom, Cabinet, CabinetError, CommitRequest, Committed, PageReplica, RoomLoop, Seed};

    /// The page's `fetch`: the first attempt starts the request and says "not yet", the retry
    /// reads the answer, exactly as `SinkCabinet` over `FetchCabinet` does in the browser.
    #[derive(Clone)]
    struct Delayed {
        cabinet: PageCabinet,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Cabinet for Delayed {
        fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return Err(CabinetError::InFlight);
            }
            self.cabinet.commit(request)
        }
    }

    let cabinet = PageCabinet::default();
    let delayed = Delayed { cabinet: cabinet.clone(), calls: Arc::default() };
    let bytes = crate::support::fixtures::pdf_pages(1);
    let dir = data_dir("page-room-retry");
    let seed = Seed { bytes: bytes.clone(), etag: None, cabinet_version: None };
    let room = RoomLoop::open(Box::new(delayed) as Box<dyn Cabinet>, "file-1", &dir, Some(seed)).expect("the page's room opens");
    let replica = PageReplica::new(BridgeRoom::new(room), "file-1", "page").expect("the page's window binds");

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "page.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_page_room(replica);
        app
    });
    h.run_steps(1);
    let ctx = h.ctx.clone();
    let id = h.state().views[0].id;
    assert!(h.state_mut().apply_edit(&ctx, note_edit("from the page", "Ada")), "the page's room takes the window's edit");
    assert!(frames_until(&mut h, |app| app.views[0].page_room().is_some_and(|room| room.version() == 1)), "the edit is the room's first version");

    assert!(!h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::InPlace), "the page's Save is queued, not run in the click");
    // The answer arrives on the room's retry cadence (5 s of the page's clock); the publication
    // is the receipt, so the Save finishes instead of waiting for a commit receipt that never comes.
    let started = std::time::Instant::now();
    let mut saved = false;
    while started.elapsed() < Duration::from_secs(20) {
        h.run_steps(1);
        if h.state().session.get(id).is_some_and(|document| !document.dirty) {
            saved = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saved, "the retry's publication marks the document saved");
    assert_eq!(cabinet.accepted().len(), 1, "the cabinet took the page room's base once");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(
        notice.contains("Committed page.pdf as version 1"),
        "the person is told what the cabinet took, not only that the room published: {notice}"
    );
}

// ── increment 1.35: the page's room rebuilt from its browser store ─────────

/// A page that reloaded restores its room from the snapshot its browser store kept and hands it
/// to the window: the document opens at the room's state, the room attaches to it without a
/// reload, and the version continues where the closed page left it.
#[test]
fn a_page_room_rebuilt_from_its_browser_store_attaches_to_the_window() {
    use pdfcraft_collab_adapter::replica::Replica;
    use pdfcraft_collab_adapter::{BridgeRoom, Cabinet, PageReplica, RoomLoop, Seed, SnapshotSink, Store};

    let cabinet = PageCabinet::default();
    let bytes = crate::support::fixtures::pdf_pages(1);
    let seed = Seed { bytes: bytes.clone(), etag: None, cabinet_version: None };
    let stored = Arc::new(std::sync::Mutex::new(None::<Vec<u8>>));
    let recorded = Arc::clone(&stored);
    let room =
        RoomLoop::open_with(Box::new(cabinet.clone()) as Box<dyn Cabinet>, "file-1", Store::in_memory(), Some(seed)).expect("the page's room opens");
    let mut bridge = BridgeRoom::new(room);
    let sink: Box<dyn SnapshotSink> = Box::new(move |_version: u64, snapshot: &[u8]| {
        *recorded.lock().expect("the shell's store") = Some(snapshot.to_vec());
    });
    bridge.set_snapshot_sink(sink);
    let mut page = PageReplica::new(bridge, "file-1", "page").expect("the page window binds");
    page.tick(1_000).expect("the page's first pump stores the seed");
    let participant = page.attach();
    participant.join().expect("the participant joins");
    page.tick(1_100).expect("the join is served");
    participant.submit("bo", pdfcraft_collab_adapter::Access::Edit, &note()).expect("the participant's note is written");
    page.tick(1_200).expect("the page journals the note");
    drop(page);

    // The page reloaded: the browser store's snapshot is the room, and its document is what the
    // shell opens before handing the room over.
    let snapshot = stored.lock().expect("the shell's store").clone().expect("the page stored a snapshot");
    let store = Store::from_snapshot(&snapshot).expect("the snapshot restores");
    let room = RoomLoop::open_with(Box::new(cabinet) as Box<dyn Cabinet>, "file-1", store, None).expect("the room reopens from the store");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(|_: u64, _: &[u8]| {}));
    let replica = PageReplica::new(bridge, "file-1", "page").expect("the reloaded page binds");
    let room_bytes = replica.base().expect("the room's document saves");
    assert_eq!(replica.version(), 1, "the reload continued the room's version");

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "page.pdf", None, room_bytes.clone()).expect("the room's document opens");
        app.attach_page_room(replica);
        app
    });
    h.run_steps(3);
    assert!(h.state().views[0].page_room().is_some(), "the rebuilt room attaches to the document the shell opened");
    assert_eq!(h.state().views[0].page_room().map(|room| room.version()), Some(1), "the window serves the restored room");
    assert_eq!(
        h.state().session.get(h.state().views[0].id).expect("the window's document").info.annotations.len(),
        1,
        "the reloaded document carries the room's note"
    );
}

// ── increment 1.37: a reader tab follows the owner's journal ───────────────

/// The owner tab and a reader tab on the same browser store: the reader opens at the owner's
/// state, then the owner's next changes arrive as appended journal lines. The shell's poll decodes
/// them and the window applies each one through the page room's follow, so the reader's document
/// grows without reopening while its own writes stay refused.
#[test]
fn a_reader_tab_follows_the_owner_journal_without_reopening() {
    use pdfcraft_collab_adapter::replica::Replica;
    use pdfcraft_collab_adapter::{BridgeRoom, Cabinet, JournalFollow, PageReplica, RelayFeed, RoomLoop, Seed, SnapshotSink, Store};

    /// The owner's browser store: the snapshot and the lines after it, as IndexedDB keeps them.
    #[derive(Clone, Default)]
    struct Sink {
        state: Arc<std::sync::Mutex<Journal>>,
    }

    #[derive(Default, Clone)]
    struct Journal {
        snapshot: Option<Vec<u8>>,
        tail: Vec<Vec<u8>>,
    }

    impl Sink {
        fn state(&self) -> (Option<Vec<u8>>, Vec<Vec<u8>>) {
            let state = self.state.lock().expect("the owner's store");
            (state.snapshot.clone(), state.tail.clone())
        }
    }

    impl SnapshotSink for Sink {
        fn store(&mut self, _version: u64, snapshot: &[u8]) {
            let mut state = self.state.lock().expect("the owner's store");
            state.snapshot = Some(snapshot.to_vec());
            state.tail.clear();
        }

        fn append(&mut self, _version: u64, record: &[u8]) {
            self.state.lock().expect("the owner's store").tail.push(record.to_vec());
        }

        fn incremental(&self) -> bool {
            true
        }
    }

    let bytes = crate::support::fixtures::pdf_pages(1);
    let seed = Seed { bytes: bytes.clone(), etag: None, cabinet_version: None };
    let sink = Sink::default();
    let room = RoomLoop::open_with(Box::new(PageCabinet::default()) as Box<dyn Cabinet>, "file-1", Store::in_memory(), Some(seed))
        .expect("the owner's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut owner = PageReplica::new(bridge, "file-1", "owner").expect("the owner's window binds");
    owner.tick(1_000).expect("the seed is stored");
    owner.submit(&note_edit("one", "owner")).expect("the owner's first edit is queued");
    owner.tick(1_100).expect("the owner journals its first edit");

    // The reader tab opens the same store, at the owner's version, and a page-room window shows it.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.clone().expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let reader = PageReplica::reader(
        BridgeRoom::new(
            RoomLoop::open_with(Box::new(PageCabinet::default()) as Box<dyn Cabinet>, "file-1", store, None).expect("the reader's room opens"),
        ),
        "file-1",
        "tab-2",
    )
    .expect("the reader binds");
    let mut follow = JournalFollow::after(reader.version());
    let room_bytes = reader.base().expect("the reader's document saves");
    let feed = RelayFeed::new();
    let shell_feed = feed.clone();

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "page.pdf", None, room_bytes.clone()).expect("the reader's document opens");
        app.attach_page_room(reader);
        app.attach_page_relay(shell_feed);
        app
    });
    h.run_steps(3);
    let id = h.state().views[0].id;
    assert!(h.state().views[0].page_relay().is_some(), "the reader tab follows the owner's journal");
    assert_eq!(h.state().session.get(id).expect("the reader's document").info.annotations.len(), 1, "the reader opens at the owner's state");

    // The owner edits twice; the shell's poll reads the lines and queues the changes.
    owner.submit(&note_edit("two", "owner")).expect("the owner's second edit is queued");
    owner.tick(2_000).expect("the owner journals its second edit");
    owner.submit(&note_edit("three", "owner")).expect("the owner's third edit is queued");
    owner.tick(2_100).expect("the owner journals its third edit");
    let (_, tail) = sink.state();
    let changes = follow.take(&tail).expect("the shell decodes the owner's lines");
    assert_eq!(changes.len(), 2, "two new lines after the reader's cursor");
    feed.push_changes(changes);

    // The next frame applies each followed change to the reader's window.
    h.run_steps(2);
    assert_eq!(
        h.state().session.get(id).expect("the reader's document").info.annotations.len(),
        3,
        "the owner's later changes reach the reader without reopening"
    );
    // The reader's window still refuses its own writes.
    let ctx = h.ctx.clone();
    assert!(!h.state_mut().apply_edit(&ctx, note_edit("mine", "tab-2")), "a reader tab does not write the room");
}

// ── increment 1.43: a reader catches up across compactions in place ─────────

/// The owner compacts its journal twice while the reader is behind. The shell reads the store's
/// latest snapshot plus tail and queues it as the reader's new base; the window rebases the room
/// and replaces its document in place — same tab, same relay feed, all five notes — and the next
/// owner line still follows. The old behaviour reloaded the page on the first compaction.
#[test]
fn a_reader_tab_catches_up_across_compactions_without_reopening() {
    use pdfcraft_collab_adapter::replica::Replica;
    use pdfcraft_collab_adapter::{BridgeRoom, Cabinet, JournalFollow, PageReplica, RelayFeed, RoomLoop, Seed, SnapshotSink, Store};

    #[derive(Clone, Default)]
    struct Sink {
        state: Arc<std::sync::Mutex<Journal>>,
    }

    #[derive(Default, Clone)]
    struct Journal {
        snapshot: Option<Vec<u8>>,
        tail: Vec<Vec<u8>>,
    }

    impl Sink {
        fn state(&self) -> (Option<Vec<u8>>, Vec<Vec<u8>>) {
            let state = self.state.lock().expect("the owner's store");
            (state.snapshot.clone(), state.tail.clone())
        }
    }

    impl SnapshotSink for Sink {
        fn store(&mut self, _version: u64, snapshot: &[u8]) {
            let mut state = self.state.lock().expect("the owner's store");
            state.snapshot = Some(snapshot.to_vec());
            state.tail.clear();
        }

        fn append(&mut self, _version: u64, record: &[u8]) {
            self.state.lock().expect("the owner's store").tail.push(record.to_vec());
        }

        fn incremental(&self) -> bool {
            true
        }
    }

    let bytes = crate::support::fixtures::pdf_pages(1);
    let seed = Seed { bytes: bytes.clone(), etag: None, cabinet_version: None };
    let sink = Sink::default();
    let room = RoomLoop::open_with(Box::new(PageCabinet::default()) as Box<dyn Cabinet>, "file-1", Store::in_memory(), Some(seed))
        .expect("the owner's room opens");
    let mut bridge = BridgeRoom::new(room);
    bridge.set_compaction_every(2);
    bridge.set_snapshot_sink(Box::new(sink.clone()));
    let mut owner = PageReplica::new(bridge, "file-1", "owner").expect("the owner's window binds");
    owner.tick(1_000).expect("the seed is stored");
    owner.submit(&note_edit("one", "owner")).expect("the owner's first edit is queued");
    owner.tick(1_100).expect("the owner journals its first edit");

    // The reader opens at the owner's version 1.
    let (snapshot, tail) = sink.state();
    let store = Store::from_snapshot_with_tail(&snapshot.expect("the owner stored a snapshot"), &tail).expect("the store restores");
    let reader = PageReplica::reader(
        BridgeRoom::new(
            RoomLoop::open_with(Box::new(PageCabinet::default()) as Box<dyn Cabinet>, "file-1", store, None).expect("the reader's room opens"),
        ),
        "file-1",
        "tab-2",
    )
    .expect("the reader binds");
    let mut follow = JournalFollow::after(reader.version());
    let room_bytes = reader.base().expect("the reader's document saves");
    let feed = RelayFeed::new();
    let shell_feed = feed.clone();

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "page.pdf", None, room_bytes.clone()).expect("the reader's document opens");
        app.attach_page_room(reader);
        app.attach_page_relay(shell_feed);
        app
    });
    h.run_steps(3);
    let id = h.state().views[0].id;
    assert_eq!(h.state().session.get(id).expect("the reader's document").info.annotations.len(), 1, "the reader opens at the owner's version 1");

    // Five more owner edits pass three compactions: the store's snapshot is at 6, no tail left.
    for (index, contents) in ["two", "three", "four", "five", "six"].iter().enumerate() {
        owner.submit(&note_edit(contents, "owner")).expect("the owner's edit is queued");
        owner.tick(1_200 + index as u64 * 100).expect("the owner journals its edit");
    }
    let (snapshot, tail) = sink.state();
    let compacted = Store::from_snapshot_with_tail(&snapshot.expect("the store compacted"), &tail).expect("the compacted store restores");
    let version = compacted.journal_version().expect("the version reads");
    assert_eq!(version, 6, "three compactions stand between the reader and the store");
    assert!(follow.version() < version, "the store's base is past the reader's cursor");
    assert!(follow.take(&tail).expect("nothing follows the snapshot").is_empty(), "the compacted store dropped the lines the reader missed");

    // The shell hands the compacted store over as the new base and moves its cursor.
    follow.rebase(version);
    feed.push_base(compacted);
    h.run_steps(3);
    assert_eq!(h.state().views[0].id, id, "the same tab stays open — no reload");
    assert_eq!(
        h.state().session.get(id).expect("the reader's document").info.annotations.len(),
        6,
        "every note the reader skipped arrives with the new base"
    );
    assert_eq!(h.state().views[0].page_room().map(|room| room.version()), Some(6), "the room stands at the new base");
    assert!(h.state().views[0].page_relay().is_some(), "the reader keeps its journal feed");
    assert!(h.state().views[0].page_room().is_some_and(|room| room.read_only()), "the caught-up tab is still a reader");

    // The owner's next edit follows through the rebased cursor.
    owner.submit(&note_edit("seven", "owner")).expect("the owner's seventh edit is queued");
    owner.tick(2_000).expect("the owner journals its seventh edit");
    let (_, tail) = sink.state();
    let changes = follow.take(&tail).expect("the next line after the rebased cursor");
    assert_eq!(changes.len(), 1, "only the line after the base");
    feed.push_changes(changes);
    h.run_steps(2);
    assert_eq!(
        h.state().session.get(id).expect("the reader's document").info.annotations.len(),
        7,
        "the reader follows the next owner line after catching up"
    );
    let ctx = h.ctx.clone();
    assert!(!h.state_mut().apply_edit(&ctx, note_edit("mine", "tab-2")), "a caught-up reader tab still does not write the room");
}
