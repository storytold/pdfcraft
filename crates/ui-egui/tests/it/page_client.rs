//! The page's window over a room somebody else hosts (increment 1.32): the joined client's events
//! are drawn by the window, a peer's change reaches the open document without a reload, a viewer
//! sees and does not write, and a revoked session names its reason in the participants row.
//!
//! The room is the real daemon listener (`apps/pdfcraft-collab-server`), the socket is a
//! `tungstenite` one behind the adapter's `ClientTransport`, and the window is the app the page
//! builds: `room_tick` ticks the client once a frame.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use pdfcraft_collab_adapter::client::{ClientTransport, LinkStatus, RoomClient};
use pdfcraft_collab_adapter::{Access, CARET_KIND, ClientRoom, CommitPolicy, Mark, PageCaret, PdfChange, Seed, StyleOverride, sha256};
use pdfcraft_collab_daemon::auth::Verifier;
use pdfcraft_collab_daemon::daemon::{Config, Daemon};
use pdfcraft_collab_daemon::ws::{Limits, Listener};
use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::presence::{Role, SyncState};
use serde::Serialize;
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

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

fn token(role: &str) -> String {
    token_as("user-7", role)
}

fn token_as(sub: &str, role: &str) -> String {
    let claims = Claims { sub, aud: "lzmkm", doc: "file-1", app: "pdfcraft", role, sid: "session-9", exp: now() + 600 };
    encode(&Header::new(Algorithm::HS256), &claims, &EncodingKey::from_secret(SECRET)).expect("the test ticket signs")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |duration| duration.as_secs())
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
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_nanos()).unwrap_or_default();
    std::env::temp_dir().join(format!("pdfcraft-page-window-{name}-{}-{nanos}", std::process::id()))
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

/// The page's socket beneath the client: the daemon's one-frame WebSocket, over `tungstenite`.
struct SocketLink {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    closed: bool,
    reason: Option<String>,
}

impl SocketLink {
    fn connect(address: SocketAddr, token: &str) -> Self {
        let mut request = format!("ws://{address}/").into_client_request().expect("the test URL is a request");
        request.headers_mut().insert("authorization", format!("Bearer {token}").parse().expect("the header value is text"));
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
            Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {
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
    PdfChange::AddAnnotation {
        name: "n1".to_owned(),
        page: 0,
        mark: Mark::Note { at: [40.0, 150.0], icon: NoteIcon::Comment },
        style: StyleOverride::default(),
        contents: "hello from the peer".to_owned(),
        author: "peer".to_owned(),
    }
}

fn note_edit(contents: &str, author: &str) -> Edit {
    let shape = Shape::Note { at: [40.0, 150.0], icon: NoteIcon::Comment };
    Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: contents.to_owned(), author: author.to_owned() })
}

fn setup(name: &str, bytes: Vec<u8>) -> (std::path::PathBuf, SocketAddr, Arc<Mutex<Daemon>>, Clock) {
    let data = root(name);
    let mut daemon = Daemon::new(config(data.clone())).expect("the daemon starts");
    let etag = format!("sha256:{}", sha256(&bytes));
    daemon.create("file-1", Seed { bytes, etag: Some(etag), cabinet_version: None }).expect("the room opens");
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

fn window(address: SocketAddr, token: String, role: Access) -> Harness<'static, PdfCraftApp> {
    Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        let link = SocketLink::connect(address, &token);
        let client = RoomClient::new(Box::new(link) as Box<dyn ClientTransport>, role);
        let room = ClientRoom::new(client, "room.pdf", "page").expect("the join is written");
        app.attach_page_client(room);
        app
    })
}

fn client_room_index(app: &PdfCraftApp) -> Option<usize> {
    app.views.iter().position(|view| view.client_room().is_some())
}

fn step_until(h: &mut Harness<'static, PdfCraftApp>, what: &str, mut ready: impl FnMut(&PdfCraftApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        h.run_steps(1);
        if ready(h.state()) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn second_client(address: SocketAddr) -> RoomClient<SocketLink> {
    second_client_as(address, "user-8")
}

fn second_client_as(address: SocketAddr, sub: &str) -> RoomClient<SocketLink> {
    let mut client = RoomClient::new(SocketLink::connect(address, &token_as(sub, "editor")), Access::Edit);
    client.join().expect("the second client joins");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        for event in client.pump().expect("the second client reads") {
            if matches!(event, pdfcraft_collab_adapter::ClientEvent::Joined { .. }) {
                return client;
            }
        }
        assert!(Instant::now() < deadline, "the second client's join is answered");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_peers_edit_reaches_the_open_document_and_a_revoke_names_its_reason() {
    let (data, address, daemon, _clock) = setup("peer", crate::support::fixtures::pdf_pages(1));
    let mut h = window(address, token("editor"), Access::Edit);
    step_until(&mut h, "the room attached to a document", |app| client_room_index(app).is_some());
    let index = client_room_index(h.state()).expect("the room is attached");
    assert_eq!(h.state().views[index].presence.role(), Some(Role::Editor), "the row names the role the page was opened with");
    assert!(matches!(h.state().views[index].presence.sync(), SyncState::Live), "a joined room reads Live");
    let id = h.state().views[index].id;

    // The second client writes through the daemon; the first window shows the change without a
    // reload: the document is the one the join's base opened, and `Applied` becomes its edit.
    let mut peer = second_client(address);
    peer.submit("peer", &note()).expect("the peer's note is written");
    step_until(&mut h, "the peer's note in the window", |app| {
        app.session
            .get(id)
            .is_some_and(|doc| doc.info.annotations.iter().any(|annotation| annotation.contents.as_deref() == Some("hello from the peer")))
    });
    let version = h.state().views[index].client_room().map(ClientRoom::version);
    assert!(version.is_some_and(|version| version >= 1), "the window counts the room's version");

    // The operator revokes the session; the daemon closes the socket with a reason, and the row
    // says why instead of showing a stale `Live`.
    daemon.lock().expect("the daemon is shared").revocation().revoke("file-1", "session-9");
    step_until(&mut h, "the revocation reason", |app| {
        client_room_index(app).is_some_and(|index| match app.views[index].presence.sync() {
            SyncState::Error(reason) => reason.contains("session revoked"),
            _ => false,
        })
    });

    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_viewer_sees_the_room_and_does_not_write() {
    let (data, address, _daemon, _clock) = setup("viewer", crate::support::fixtures::pdf_pages(1));
    let mut h = window(address, token("viewer"), Access::View);
    step_until(&mut h, "the viewer's room attached", |app| client_room_index(app).is_some());
    let index = client_room_index(h.state()).expect("the room is attached");
    assert_eq!(h.state().views[index].presence.role(), Some(Role::Viewer), "the row names the viewer");
    assert_eq!(h.state().views[index].presence.restriction(), Some("View only"));

    let id = h.state().views[index].id;
    let before = h.state().session.get(id).map_or(0, |doc| doc.info.annotations.len());
    let ctx = h.ctx.clone();
    assert!(!h.state_mut().apply_edit(&ctx, note_edit("not mine", "viewer")), "a viewer's edit is refused");
    let after = h.state().session.get(id).map_or(0, |doc| doc.info.annotations.len());
    assert_eq!(before, after, "the viewer's document is unchanged");

    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_peers_caret_reaches_the_page_window_and_leaves_with_the_peer() {
    let (data, address, _daemon, _clock) = setup("caret", crate::support::fixtures::pdf_pages(1));
    let token = token("editor");
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&egui::Context::default(), "panel", "comments").unwrap();
        let link = SocketLink::connect(address, &token);
        let client = RoomClient::new(Box::new(link) as Box<dyn ClientTransport>, Access::Edit);
        let room = ClientRoom::new(client, "room.pdf", "page").expect("the join is written");
        app.attach_page_client(room);
        app
    });
    step_until(&mut h, "the room attached to a document", |app| client_room_index(app).is_some());

    // The second client joins and puts its caret on the first page. The window shows the caret and
    // names the participant, without a reload of its own document.
    let mut peer = second_client_as(address, "user-8");
    let caret = PageCaret { page: 0, offset: [40.0, 120.0] };
    peer.presence("Bo", CARET_KIND, &caret.to_payload()).expect("the peer's caret is written");
    step_until(&mut h, "the peer's caret in the window", |app| {
        app.views.iter().any(|view| {
            view.presence.peers().iter().any(|peer| peer.caret.as_ref().is_some_and(|c| c.page == caret.page && c.offset == caret.offset))
        })
    });
    h.get_by_role_and_label(egui::accesskit::Role::List, "Participants");
    h.get_by_role_and_label(egui::accesskit::Role::ListItem, "Bo");

    // The peer leaves: its socket closes, the room says who left, and no caret outlives it.
    drop(peer);
    step_until(&mut h, "the peer's leave", |app| app.views.iter().all(|view| view.presence.peers().is_empty()));
    assert!(h.query_by_label("Bo").is_none(), "the row no longer names the peer who left");

    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_window_without_a_room_client_is_single_user() {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.open_bytes(&egui::Context::default(), "plain.pdf", None, crate::support::fixtures::pdf_pages(1)).unwrap();
        app
    });
    h.run_steps(4);
    let view = &h.state().views[0];
    assert!(view.client_room().is_none(), "no room is followed without one attached");
    assert!(!view.presence.is_shared(), "the participants row stays empty");
}
