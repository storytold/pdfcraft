//! The page's WebSocket client against the real listener: two clients that converge, a viewer the
//! daemon refuses on every write channel, a stale commit that surfaces as a conflict, and a
//! revoked session that closes with a reason.
//!
//! The client driver is the adapter's [`RoomClient`]; the browser supplies a `web-sys` socket and
//! this test supplies a `tungstenite` one behind the same [`ClientTransport`], so the frames and
//! the state machine are exactly the page's. One client authenticates with the native
//! `Authorization` header and the other offers the `pdfcraft`/`ticket.<jwt>` sub-protocol pair, so
//! both handshake shapes the daemon accepts are exercised.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use pdfcraft_collab_adapter::client::{ClientEvent, ClientTransport, LinkStatus, RoomClient};
use pdfcraft_collab_adapter::{Access, PdfChange, PeerMessage, Publication, Seed, sha256};
use pdfcraft_collab_daemon::auth::Verifier;
use pdfcraft_collab_daemon::daemon::{Config, Daemon};
use pdfcraft_collab_daemon::ws::{Limits, Listener};
use pdfcraft_testkit::Pdf;
use serde::Serialize;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

fn fixture() -> Vec<u8> {
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>")
        .stream("", "BT /F1 24 Tf 20 150 Td (Page 1) Tj ET")
        .build()
}

fn seed() -> Seed {
    let bytes = fixture();
    let etag = format!("sha256:{}", sha256(&bytes));
    Seed { bytes, etag: Some(etag), cabinet_version: None }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |duration| duration.as_secs())
}

#[derive(Serialize)]
struct Claims<'a> {
    sub: &'a str,
    aud: &'a str,
    doc: &'a str,
    app: &'a str,
    role: &'a str,
    sid: &'a str,
    exp: u64,
}

fn token(role: &str, file: &str) -> String {
    let claims = Claims { sub: "user-7", aud: "lzmkm", doc: file, app: "pdfcraft", role, sid: "session-9", exp: now() + 600 };
    encode(&Header::new(Algorithm::HS256), &claims, &EncodingKey::from_secret(SECRET)).expect("the test ticket signs")
}

fn config(data: std::path::PathBuf, callback: Option<String>) -> Config {
    Config {
        data,
        documents: None,
        callback,
        callback_token: None,
        verifier: Arc::new(Verifier::hs256(SECRET, "lzmkm", "pdfcraft").expect("a 32-byte secret")),
        limits: Limits { max_rooms: 8, ..Limits::default() },
        policy: pdfcraft_collab_adapter::CommitPolicy::default(),
        max_source_bytes: 8 << 20,
    }
}

fn root(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("pdfcraft-page-client-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

struct Clock {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Clock {
    fn spawn(daemon: Arc<Mutex<Daemon>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        let thread = thread::spawn(move || {
            while !running.load(Ordering::SeqCst) {
                if let Ok(mut daemon) = daemon.lock() {
                    let now = daemon.elapsed_ms();
                    daemon.pump_all(now);
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The page's socket beneath the client: one WebSocket message is one frame, no length prefix.
struct SocketLink {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    closed: bool,
    reason: Option<String>,
}

impl SocketLink {
    fn connect(address: SocketAddr, token: &str, subprotocol: bool) -> Self {
        let mut request = format!("ws://{address}/").into_client_request().expect("the test URL is a request");
        if subprotocol {
            // The browser cannot set an `Authorization` header; it offers the ticket as a
            // sub-protocol and the daemon echoes `pdfcraft` back.
            let offers = format!("pdfcraft, ticket.{token}");
            request.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_str(&offers).expect("the sub-protocol is text"));
        } else {
            request.headers_mut().insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).expect("the header value is text"));
        }
        let (mut socket, _) = tungstenite::connect(request).expect("the daemon admits the ticket");
        if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
            stream.set_read_timeout(Some(Duration::from_millis(50))).expect("the test socket takes a timeout");
        }
        Self { socket, closed: false, reason: None }
    }
}

impl ClientTransport for SocketLink {
    fn send(&mut self, body: &[u8]) -> Result<(), pdfcraft_collab_adapter::AdapterError> {
        self.socket
            .send(Message::Binary(body.to_vec().into()))
            .map_err(|error| pdfcraft_collab_adapter::AdapterError::Live(format!("the test socket writes: {error}")))
    }

    fn poll(&mut self) -> Result<Option<Vec<u8>>, pdfcraft_collab_adapter::AdapterError> {
        if self.closed {
            return Ok(None);
        }
        match self.socket.read() {
            Ok(Message::Binary(bytes)) => Ok(Some(bytes.to_vec())),
            Ok(Message::Text(text)) => Ok(Some(text.as_bytes().to_vec())),
            Ok(Message::Close(frame)) => {
                self.closed = true;
                self.reason = frame.and_then(|frame| (!frame.reason.is_empty()).then(|| frame.reason.to_string()));
                Ok(None)
            }
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) =>
            {
                Ok(None)
            }
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::Protocol(_)) => {
                self.closed = true;
                Ok(None)
            }
            Err(error) => {
                self.closed = true;
                self.reason = Some(error.to_string());
                Ok(None)
            }
        }
    }

    fn status(&self) -> LinkStatus {
        if self.closed { LinkStatus::Closed } else { LinkStatus::Open }
    }

    fn close_reason(&self) -> Option<String> {
        self.reason.clone()
    }
}

fn note() -> PdfChange {
    PdfChange::from_value(&json!({
        "action": "annotation.add",
        "nm": "n1",
        "page": 0,
        "shape": {"kind": "note", "at": [40.0, 250.0], "icon": "comment"},
        "contents": "hello",
        "author": "editor",
    }))
    .expect("the note reads")
}

fn wait(client: &mut RoomClient<SocketLink>, what: &str, mut matches: impl FnMut(&ClientEvent) -> bool) -> ClientEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let events = client.pump().expect("the client reads the room");
        for event in events {
            if matches(&event) {
                return event;
            }
        }
        assert!(Instant::now() < deadline, "no `{what}` within 5 s");
        thread::sleep(Duration::from_millis(5));
    }
}

fn join(client: &mut RoomClient<SocketLink>) -> ClientEvent {
    client.join().expect("the join is written");
    wait(client, "joined", |event| matches!(event, ClientEvent::Joined { .. }))
}

fn joined_parts(event: ClientEvent) -> (u64, u64, Vec<u8>, Vec<pdfcraft_collab_adapter::client::JoinedChange>) {
    match event {
        ClientEvent::Joined { version, epoch, base, tail, .. } => (version, epoch, base, tail),
        other => panic!("expected a join answer, got {other:?}"),
    }
}

/// A cabinet that answers `409 Conflict` to every commit, so a stale base reaches the client as a
/// `conflict` publication instead of a success.
fn stale_cabinet() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("the stub binds");
    let address = listener.local_addr().expect("the stub has an address");
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            // Read the commit body too: dropping the socket with unread bytes resets it and hides
            // the `409` behind a transport error.
            let header_end = request.windows(4).position(|window| window == b"\r\n\r\n").map_or(request.len(), |end| end + 4);
            let length = String::from_utf8_lossy(&request[..header_end])
                .lines()
                .find_map(|line| {
                    let lower = line.to_ascii_lowercase();
                    lower.strip_prefix("content-length:").and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while request.len() < header_end + length {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            let body = b"{\"etag\":\"sha256:another-copy\"}";
            let head =
                format!("HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    format!("http://{address}/commit")
}

fn setup(name: &str, callback: Option<String>) -> (std::path::PathBuf, SocketAddr, Arc<Mutex<Daemon>>, Clock) {
    let data = root(name);
    let mut daemon = Daemon::new(config(data.clone(), callback)).expect("the daemon starts");
    daemon.create("file-1", seed()).expect("the room opens");
    let hub = daemon.hub();
    let revoked = daemon.revocation();
    let verifier = Arc::new(Verifier::hs256(SECRET, "lzmkm", "pdfcraft").expect("a 32-byte secret"));
    let limits = Limits { max_rooms: 8, ..Limits::default() };
    let listener = Listener::bind(SocketAddr::from(([127, 0, 0, 1], 0)), None, verifier, hub, revoked, limits).expect("the listener binds");
    let address = listener.local_addr().expect("the listener has an address");
    let _listener = listener.spawn().expect("the listener runs");
    let daemon = Arc::new(Mutex::new(daemon));
    let clock = Clock::spawn(daemon.clone());
    (data, address, daemon, clock)
}

#[test]
fn the_page_client_joins_converges_and_a_viewer_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (data, address, _daemon, _clock) = setup("converge", None);

    let mut editor = RoomClient::new(SocketLink::connect(address, &token("editor", "file-1"), false), Access::Edit);
    let (version, epoch, base, tail) = joined_parts(join(&mut editor));
    assert_eq!(version, 0);
    assert_eq!(epoch, 0);
    assert!(base.starts_with(b"%PDF"), "the join carries the committed base");
    assert!(tail.is_empty());

    // The second editor offers the browser's sub-protocol pair instead of a header.
    let mut second = RoomClient::new(SocketLink::connect(address, &token("editor", "file-1"), true), Access::Edit);
    let _ = joined_parts(join(&mut second));

    editor.submit("ignored", &note())?;
    let accepted = wait(&mut editor, "accepted", |event| matches!(event, ClientEvent::Accepted { .. }));
    assert!(matches!(accepted, ClientEvent::Accepted { version: 1, .. }), "{accepted:?}");
    let applied = wait(&mut second, "applied", |event| matches!(event, ClientEvent::Applied { .. }));
    match applied {
        ClientEvent::Applied { version, change } => {
            assert_eq!(version, 1);
            assert_eq!(*change, note(), "the other editor sees the change the room accepted");
        }
        other => panic!("expected an applied change, got {other:?}"),
    }

    // A viewer's ticket binds the connection: the client's own `Edit` label does not widen it, and
    // every write channel is refused by the daemon.
    let mut viewer = RoomClient::new(SocketLink::connect(address, &token("viewer", "file-1"), true), Access::Edit);
    assert_eq!(viewer.role(), Access::Edit);
    let _ = joined_parts(join(&mut viewer));
    viewer.submit("viewer", &note())?;
    let refused = wait(&mut viewer, "submit refusal", |event| matches!(event, ClientEvent::Refused { .. }));
    assert!(matches!(&refused, ClientEvent::Refused { kind, .. } if kind == "forbidden"), "{refused:?}");
    viewer.commit()?;
    let refused = wait(&mut viewer, "commit refusal", |event| matches!(event, ClientEvent::Refused { .. }));
    assert!(matches!(&refused, ClientEvent::Refused { kind, .. } if kind == "forbidden"), "{refused:?}");
    viewer.publish()?;
    let refused = wait(&mut viewer, "publish refusal", |event| matches!(event, ClientEvent::Refused { .. }));
    assert!(matches!(&refused, ClientEvent::Refused { kind, .. } if kind == "forbidden"), "{refused:?}");

    // A late joiner catches up from the committed base and the journal tail, not from the peers.
    let mut late = RoomClient::new(SocketLink::connect(address, &token("editor", "file-1"), false), Access::Edit);
    let (version, _, base, tail) = joined_parts(join(&mut late));
    assert_eq!(version, 1);
    assert!(base.starts_with(b"%PDF"));
    assert_eq!(tail.len(), 1, "the accepted change is the join's tail");
    assert_eq!(tail[0].version, 1);
    assert_eq!(tail[0].change, note());

    let _ = std::fs::remove_dir_all(&data);
    Ok(())
}

#[test]
fn a_stale_commit_is_a_conflict_and_a_revoke_closes_with_a_reason() -> Result<(), Box<dyn std::error::Error>> {
    let (data, address, daemon, _clock) = setup("stale", Some(stale_cabinet()));

    let mut editor = RoomClient::new(SocketLink::connect(address, &token("editor", "file-1"), false), Access::Edit);
    let _ = joined_parts(join(&mut editor));
    editor.submit("editor", &note())?;
    let _ = wait(&mut editor, "accepted", |event| matches!(event, ClientEvent::Accepted { .. }));

    editor.commit()?;
    let published = wait(&mut editor, "published", |event| matches!(event, ClientEvent::Published(_)));
    match published {
        ClientEvent::Published(Publication::Refused { kind, message }) => {
            assert_eq!(kind, "conflict", "a 409 reaches the page as a conflict: {message}")
        }
        other => panic!("expected a refused publication, got {other:?}"),
    }

    // The operator revokes the session; the daemon closes the live socket with a reason the page
    // can show, not a bare drop.
    let revoked = daemon.lock().expect("the daemon is shared").revocation();
    revoked.revoke("file-1", "session-9");
    let closed = wait(&mut editor, "closed", |event| matches!(event, ClientEvent::Closed { .. }));
    match closed {
        ClientEvent::Closed { reason } => {
            assert_eq!(reason.as_deref(), Some("session revoked"), "the close frame names the revocation");
        }
        other => panic!("expected a close, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&data);
    Ok(())
}

/// The daemon's wire type is the adapter's: a client frame is the same JSON a `BridgePeer`
/// writes, so the test pins the shapes the page reads.
#[test]
fn the_client_frames_are_the_host_frames() {
    let join = serde_json::to_value(PeerMessage::Join).expect("join is JSON");
    assert_eq!(join, json!({"type": "join"}));
    let commit = serde_json::to_value(PeerMessage::Commit).expect("commit is JSON");
    assert_eq!(commit, json!({"type": "commit"}));
    let published: Value = json!({"type": "published", "answer": {"status": "refused", "kind": "conflict", "message": "x"}});
    assert!(serde_json::from_value::<pdfcraft_collab_adapter::RoomMessage>(published).is_ok());
}
