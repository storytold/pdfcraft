//! End-to-end cases for the daemon: the listener, the verified ticket, the room a verified
//! `submit` reaches, the health endpoint and the control plane.
//!
//! The room loop is the adapter's own; these cases only prove that the shell around it admits the
//! right peers and answers them over the wire.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use pdfcraft_collab_adapter::{CommitPolicy, Seed, sha256};
use pdfcraft_collab_daemon::auth::Verifier;
use pdfcraft_collab_daemon::daemon::{Config, Daemon};
use pdfcraft_collab_daemon::service;
use pdfcraft_collab_daemon::ws::{Limits, Listener};
use pdfcraft_testkit::Pdf;
use serde::Serialize;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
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

fn config(data: std::path::PathBuf) -> Config {
    Config {
        data,
        documents: None,
        callback: None,
        callback_token: None,
        verifier: Arc::new(Verifier::hs256(SECRET, "lzmkm", "pdfcraft").expect("a 32-byte secret")),
        limits: Limits { max_rooms: 8, ..Limits::default() },
        policy: CommitPolicy::default(),
        max_source_bytes: 8 << 20,
    }
}

fn root(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("pdfcraft-collab-ws-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

/// The clock the room loop runs on while a test talks to its listener.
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

fn connect(address: SocketAddr, token: &str) -> WebSocket<MaybeTlsStream<TcpStream>> {
    let mut request = format!("ws://{address}/").into_client_request().expect("the test URL is a request");
    request.headers_mut().insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).expect("the header value is text"));
    let (mut socket, _) = tungstenite::connect(request).expect("the daemon accepts the ticket");
    if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
        stream.set_read_timeout(Some(Duration::from_secs(5))).expect("the test socket takes a timeout");
    }
    socket
}

fn send(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, message: &Value) {
    socket.send(Message::text(message.to_string())).expect("the peer writes its frame");
}

fn receive(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> Value {
    match socket.read().expect("the daemon answers") {
        Message::Text(text) => serde_json::from_str(text.as_str()).expect("the answer is JSON"),
        Message::Binary(bytes) => serde_json::from_slice(&bytes).expect("the answer is JSON"),
        other => panic!("the daemon sent {other:?}"),
    }
}

fn note() -> Value {
    json!({
        "action": "annotation.add",
        "nm": "n1",
        "page": 0,
        "shape": {"kind": "note", "at": [40.0, 250.0], "icon": "comment"},
        "contents": "hello",
        "author": "editor",
    })
}

#[test]
fn an_editor_s_change_reaches_the_second_client_and_a_viewer_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let data = root("converge");
    let mut daemon = Daemon::new(config(data.clone()))?;
    daemon.create("file-1", seed())?;
    let hub = daemon.hub();
    let revoked = daemon.revocation();
    let verifier = Arc::new(Verifier::hs256(SECRET, "lzmkm", "pdfcraft")?);
    let limits = Limits { max_rooms: 8, ..Limits::default() };
    let listener = Listener::bind(SocketAddr::from(([127, 0, 0, 1], 0)), None, verifier, hub, revoked, limits)?;
    let address = listener.local_addr()?;
    listener.spawn().map_err(std::io::Error::other)?;
    let daemon = Arc::new(Mutex::new(daemon));
    let _clock = Clock::spawn(daemon.clone());

    let mut editor = connect(address, &token("editor", "file-1"));
    let mut viewer = connect(address, &token("viewer", "file-1"));
    send(&mut editor, &json!({"type": "join"}));
    send(&mut viewer, &json!({"type": "join"}));
    let editor_join = receive(&mut editor);
    let viewer_join = receive(&mut viewer);
    assert_eq!(editor_join["type"], "joined");
    assert_eq!(viewer_join["type"], "joined");
    assert_eq!(editor_join["version"], 0);

    send(&mut editor, &json!({"type": "submit", "actor": "ignored", "access": "view", "change": note()}));
    let accepted = receive(&mut editor);
    assert_eq!(accepted["type"], "accepted", "{accepted}");
    assert_eq!(accepted["version"], 1);
    let applied = receive(&mut viewer);
    assert_eq!(applied["type"], "applied", "{applied}");
    assert_eq!(applied["version"], 1);

    send(&mut viewer, &json!({"type": "submit", "actor": "viewer", "access": "edit", "change": note()}));
    let refused = receive(&mut viewer);
    assert_eq!(refused["type"], "refused", "{refused}");
    assert_eq!(refused["kind"], "forbidden");

    let _ = std::fs::remove_dir_all(&data);
    Ok(())
}

#[test]
fn a_ticket_for_another_file_is_refused_at_the_handshake() -> Result<(), Box<dyn std::error::Error>> {
    let data = root("wrong-file");
    let mut daemon = Daemon::new(config(data.clone()))?;
    daemon.create("file-1", seed())?;
    let hub = daemon.hub();
    let revoked = daemon.revocation();
    let verifier = Arc::new(Verifier::hs256(SECRET, "lzmkm", "pdfcraft")?);
    let limits = Limits { max_rooms: 8, ..Limits::default() };
    let listener = Listener::bind(SocketAddr::from(([127, 0, 0, 1], 0)), None, verifier, hub, revoked, limits)?;
    let address = listener.local_addr()?;
    listener.spawn().map_err(std::io::Error::other)?;
    let _daemon = daemon;

    let mut request = format!("ws://{address}/").into_client_request()?;
    request.headers_mut().insert("authorization", HeaderValue::from_str(&format!("Bearer {}", token("editor", "file-2")))?);
    let refused = tungstenite::connect(request);
    assert!(refused.is_err(), "a ticket for another file does not open a socket for file-1");

    let _ = std::fs::remove_dir_all(&data);
    Ok(())
}

#[test]
fn health_and_metrics_report_the_room() -> Result<(), Box<dyn std::error::Error>> {
    let data = root("health");
    let mut daemon = Daemon::new(config(data.clone()))?;
    daemon.create("file-1", seed())?;
    let daemon = Arc::new(Mutex::new(daemon));
    let address = service::spawn_health(SocketAddr::from(([127, 0, 0, 1], 0)), daemon).map_err(std::io::Error::other)?;

    let (status, body) = http_get(address, "/health")?;
    assert_eq!(status, 200);
    let health: Value = serde_json::from_slice(&body)?;
    assert_eq!(health["ok"], true);
    assert_eq!(health["rooms"], 1);

    let (status, body) = http_get(address, "/metrics")?;
    assert_eq!(status, 200);
    let metrics = String::from_utf8(body)?;
    assert!(metrics.contains("pdfcraft_collab_rooms 1"), "{metrics}");
    assert!(metrics.contains("pdfcraft_collab_room_version{room=\"file-1\"} 0"), "{metrics}");

    let _ = std::fs::remove_dir_all(&data);
    Ok(())
}

#[test]
fn the_control_plane_creates_a_room_and_refuses_a_url() -> Result<(), Box<dyn std::error::Error>> {
    let data = root("control");
    let daemon = Arc::new(Mutex::new(Daemon::new(config(data.clone()))?));
    let verifier = Arc::new(Verifier::hs256(SECRET, "lzmkm", "pdfcraft")?);
    let address = service::spawn_control(SocketAddr::from(([127, 0, 0, 1], 0)), daemon.clone(), verifier, 8 << 20).map_err(std::io::Error::other)?;
    let bytes = fixture();
    let etag = format!("sha256:{}", sha256(&bytes));

    let created = http_post(
        address,
        "/v1/sessions",
        &json!({"jwt": token("editor", "file-1"), "fileId": "file-1", "etag": etag, "bytes": encode_bytes(&bytes)}),
    )?;
    assert_eq!(created.0, 200, "{:?}", created.1);
    assert_eq!(created.1["created"], true);
    assert_eq!(created.1["version"], 0);

    let reopened = http_post(
        address,
        "/v1/sessions",
        &json!({"jwt": token("editor", "file-1"), "fileId": "file-1", "etag": etag, "bytes": encode_bytes(&bytes)}),
    )?;
    assert_eq!(reopened.0, 200, "{:?}", reopened.1);
    assert_eq!(reopened.1["created"], false);

    let url = http_post(address, "/v1/sessions", &json!({"jwt": token("editor", "file-1"), "fileId": "file-1", "url": "http://cabinet/file"}))?;
    assert_eq!(url.0, 403);

    let viewer = http_post(
        address,
        "/v1/sessions",
        &json!({"jwt": token("viewer", "file-1"), "fileId": "file-1", "etag": etag, "bytes": encode_bytes(&bytes)}),
    )?;
    assert_eq!(viewer.0, 403);

    let _ = std::fs::remove_dir_all(&data);
    Ok(())
}

fn encode_bytes(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn http_get(address: SocketAddr, path: &str) -> Result<(u16, Vec<u8>), Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    read_http(&mut stream)
}

fn http_post(address: SocketAddr, path: &str, body: &Value) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let body = body.to_string();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let (status, bytes) = read_http(&mut stream)?;
    Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
}

fn read_http(stream: &mut TcpStream) -> Result<(u16, Vec<u8>), Box<dyn std::error::Error>> {
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    let split = response.windows(4).position(|window| window == b"\r\n\r\n").ok_or("no header terminator")?;
    let head = std::str::from_utf8(&response[..split])?;
    let status = head.lines().next().and_then(|line| line.split_whitespace().nth(1)).ok_or("no status")?.parse::<u16>()?;
    Ok((status, response[split + 4..].to_vec()))
}
