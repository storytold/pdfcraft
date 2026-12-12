//! The window's own room (increment 1.24): `room_tick` serves a loopback socket and publishes the
//! base through the cabinet's HTTP callback, while the same app without a room stays single-user.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use egui_kittest::Harness;
use pdfcraft_collab_adapter::{AccessWire, HostConfig, HostedRoom, Mark, PdfChange, PeerMessage, Publication, RoomMessage, StyleOverride};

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

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "hosted.pdf", None, bytes.clone()).unwrap();
        app.views[0].attach_hosted_room(room);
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
    assert_eq!(h.state().views[0].hosted_room().map(HostedRoom::version), Some(1), "the window's room counts the accepted version");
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
