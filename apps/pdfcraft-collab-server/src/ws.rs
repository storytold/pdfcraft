//! The WebSocket/TLS side of the daemon: one listener, one room per file, and the transport the
//! adapter's `HostDriver` pumps.
//!
//! A connection is admitted only after its cabinet ticket verifies. The ticket binds it to one
//! file and one role; the role is written over every `submit` frame's own `access` field, so a
//! client cannot talk itself into an editor's rights, and `commit`/`publish`/`resolve` are refused
//! for a role that may not edit. The verified `sub` replaces the frame's `actor`, so a peer cannot
//! journal a change under somebody else's name.
//!
//! The framing is the adapter's own [`HostFrame`] JSON: a text or binary WebSocket message carries
//! one [`PeerMessage`](pdfcraft_collab_adapter::PeerMessage), and the answers are the adapter's
//! [`RoomMessage`](pdfcraft_collab_adapter::RoomMessage). Nothing here knows what a change means;
//! the room loops over them.
//!
//! Threads are deliberately plain: one blocking accept thread and one thread per peer with a short
//! read timeout. The room loop is never blocked by a slow socket — answers queue in a bounded
//! channel and the peer's own thread drains it.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use pdfcraft_collab_adapter::host::{HostFrame, HostTransport, MAX_FRAME_BYTES};
use pdfcraft_collab_adapter::{Access, AdapterError, PeerId};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::Value;
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::http::header::{AUTHORIZATION, HeaderValue, SEC_WEBSOCKET_PROTOCOL};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::auth::{Session, Verifier};

/// The daemon's own bounds. Every one is a refusal rather than a growth: a listener that cannot
/// say no is an unbounded allocation.
#[derive(Clone, Debug)]
pub struct Limits {
    /// One WebSocket message may carry a join's whole base, so this is the adapter's frame bound.
    pub max_frame_bytes: usize,
    /// Connections held by the listener at once.
    pub max_connections: usize,
    /// Room directories the daemon opens.
    pub max_rooms: usize,
    /// Frames queued for the room loop from all peers of one room.
    pub max_inbox: usize,
    /// Answers queued for one peer before it is dropped.
    pub max_outbound: usize,
    /// How long one read waits before the peer's thread checks revocation and drains answers.
    pub poll_timeout: Duration,
    /// How long the TLS and WebSocket handshake may take.
    pub handshake_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: MAX_FRAME_BYTES,
            max_connections: 64,
            max_rooms: 256,
            max_inbox: 1024,
            max_outbound: 64,
            poll_timeout: Duration::from_millis(20),
            handshake_timeout: Duration::from_secs(10),
        }
    }
}

/// The sessions an operator revoked. Shared by the control plane, the accept loop and the peer
/// threads; a revoked ticket's live socket closes on its next poll and a new handshake with it is
/// refused. The set lives in memory, so a restart forgets revocations — the ticket's own `exp` is
/// the durable bound.
#[derive(Clone, Default)]
pub struct Revocation {
    revoked: Arc<Mutex<HashSet<(String, String)>>>,
}

impl Revocation {
    pub fn revoke(&self, file: &str, session: &str) {
        if let Ok(mut revoked) = self.revoked.lock() {
            revoked.insert((file.to_owned(), session.to_owned()));
        }
    }

    pub fn is_revoked(&self, file: &str, session: &str) -> bool {
        self.revoked.lock().is_ok_and(|revoked| revoked.contains(&(file.to_owned(), session.to_owned())))
    }
}

/// One answer or a close for a peer's own thread.
#[derive(Debug)]
enum Command {
    Send(Vec<u8>),
    Close,
}

struct PeerConn {
    session: Session,
    answers: SyncSender<Command>,
}

struct RoomWsInner {
    file: String,
    peers: Mutex<BTreeMap<PeerId, PeerConn>>,
    inbox: Mutex<VecDeque<HostFrame>>,
    next: AtomicU64,
    limits: Limits,
}

/// One room's connected peers and the frames they sent. Cloning it is cheap; the accept loop and
/// the room's transport share one inner value.
#[derive(Clone)]
pub struct RoomWs {
    inner: Arc<RoomWsInner>,
}

impl RoomWs {
    pub fn new(file: impl Into<String>, limits: Limits) -> Self {
        Self {
            inner: Arc::new(RoomWsInner {
                file: file.into(),
                peers: Mutex::new(BTreeMap::new()),
                inbox: Mutex::new(VecDeque::new()),
                next: AtomicU64::new(0),
                limits,
            }),
        }
    }

    pub fn file(&self) -> &str {
        &self.inner.file
    }

    /// The transport the room's `HostDriver` owns.
    pub fn transport(&self) -> RoomTransport {
        RoomTransport { room: self.clone() }
    }

    fn attach(&self, session: Session, answers: SyncSender<Command>) -> Result<PeerId, AttachError> {
        let mut peers = self.inner.peers.lock().map_err(|_| AttachError::Unavailable)?;
        if peers.len() >= self.inner.limits.max_connections {
            return Err(AttachError::Full);
        }
        let peer = self.inner.next.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        peers.insert(peer, PeerConn { session, answers });
        Ok(peer)
    }

    fn detach(&self, peer: PeerId) {
        if let Ok(mut peers) = self.inner.peers.lock() {
            peers.remove(&peer);
        }
    }

    fn push(&self, frame: HostFrame) -> bool {
        match self.inner.inbox.lock() {
            Ok(mut inbox) => {
                if inbox.len() >= self.inner.limits.max_inbox {
                    false
                } else {
                    inbox.push_back(frame);
                    true
                }
            }
            Err(_) => false,
        }
    }

    fn send(&self, peer: PeerId, body: &[u8]) {
        let Ok(mut peers) = self.inner.peers.lock() else { return };
        let Some(connection) = peers.get(&peer) else { return };
        match connection.answers.try_send(Command::Send(body.to_vec())) {
            Ok(()) => {}
            // A peer that stopped reading is dropped rather than allowed to grow the queue.
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                peers.remove(&peer);
            }
        }
    }

    pub(crate) fn close_session(&self, session: &str) {
        let Ok(mut peers) = self.inner.peers.lock() else { return };
        peers.retain(|_, connection| {
            if connection.session.session == session {
                let _ = connection.answers.try_send(Command::Close);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn peers(&self) -> Vec<PeerId> {
        self.inner.peers.lock().map_or_else(|_| Vec::new(), |peers| peers.keys().copied().collect())
    }

    pub(crate) fn count(&self) -> usize {
        self.inner.peers.lock().map_or(0, |peers| peers.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("the room is not open")]
    NotFound,
    #[error("the room holds as many peers as it may")]
    Full,
    #[error("the room's peer table is unavailable")]
    Unavailable,
}

/// The room's transport. `poll` reads the frames peers pushed; `send` queues an answer.
pub struct RoomTransport {
    room: RoomWs,
}

impl HostTransport for RoomTransport {
    fn poll(&mut self) -> Result<Option<HostFrame>, AdapterError> {
        let mut inbox = lock(&self.room.inner.inbox)?;
        Ok(inbox.pop_front())
    }

    fn send(&mut self, peer: PeerId, body: &[u8]) -> Result<(), AdapterError> {
        self.room.send(peer, body);
        Ok(())
    }

    fn peers(&self) -> Vec<PeerId> {
        self.room.peers()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, AdapterError> {
    mutex.lock().map_err(|_| AdapterError::Live("the room's transport lock is poisoned".to_owned()))
}

/// The rooms the accept loop may attach a peer to. The daemon inserts a room before its listener
/// can see it, and a peer whose ticket names an unopened file is closed.
#[derive(Clone, Default)]
pub struct Hub {
    rooms: Arc<Mutex<BTreeMap<String, RoomWs>>>,
}

impl Hub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, file: &str, room: RoomWs) -> Result<(), AdapterError> {
        let mut rooms = lock(&self.rooms)?;
        rooms.insert(file.to_owned(), room);
        Ok(())
    }

    pub fn remove(&self, file: &str) {
        if let Ok(mut rooms) = self.rooms.lock() {
            rooms.remove(file);
        }
    }

    pub fn room(&self, file: &str) -> Option<RoomWs> {
        self.rooms.lock().ok().and_then(|rooms| rooms.get(file).cloned())
    }

    pub fn has_room(&self, file: &str) -> bool {
        self.rooms.lock().is_ok_and(|rooms| rooms.contains_key(file))
    }

    fn attach(&self, session: &Session, answers: SyncSender<Command>) -> Result<(RoomWs, PeerId), AttachError> {
        let room = self.room(&session.file).ok_or(AttachError::NotFound)?;
        let peer = room.attach(session.clone(), answers)?;
        Ok((room, peer))
    }
}

/// The listener and everything a peer's thread needs.
pub struct Accept {
    verifier: Arc<Verifier>,
    hub: Hub,
    revoked: Revocation,
    limits: Limits,
    tls: Option<Arc<ServerConfig>>,
    active: Arc<AtomicUsize>,
}

impl Accept {
    /// The accept loop. Blocks forever; a listener error ends it.
    pub fn run(self, listener: TcpListener) {
        for stream in listener.incoming() {
            let Ok(tcp) = stream else { continue };
            if self.active.fetch_add(1, Ordering::SeqCst) >= self.limits.max_connections {
                self.active.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let accept = self.clone_for_peer();
            let active = self.active.clone();
            let spawned = thread::Builder::new().name("pdfcraft-collab-peer".to_owned()).spawn(move || {
                serve_peer(tcp, &accept);
                active.fetch_sub(1, Ordering::SeqCst);
            });
            if spawned.is_err() {
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn clone_for_peer(&self) -> Self {
        Self {
            verifier: self.verifier.clone(),
            hub: self.hub.clone(),
            revoked: self.revoked.clone(),
            limits: self.limits.clone(),
            tls: self.tls.clone(),
            active: self.active.clone(),
        }
    }
}

/// A bound listener plus the accept loop's thread.
pub struct Listener {
    listener: TcpListener,
    accept: Accept,
}

impl Listener {
    pub fn bind(
        addr: SocketAddr,
        tls: Option<Arc<ServerConfig>>,
        verifier: Arc<Verifier>,
        hub: Hub,
        revoked: Revocation,
        limits: Limits,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(addr).map_err(|error| format!("could not listen on {addr}: {error}"))?;
        let accept = Accept { verifier, hub, revoked, limits, tls, active: Arc::new(AtomicUsize::new(0)) };
        Ok(Self { listener, accept })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, String> {
        self.listener.local_addr().map_err(|error| format!("the listener has no address: {error}"))
    }

    /// The accept loop's thread. A spawn failure is reported rather than silently losing the
    /// listener.
    pub fn spawn(self) -> Result<thread::JoinHandle<()>, String> {
        thread::Builder::new()
            .name("pdfcraft-collab-listener".to_owned())
            .spawn(move || self.accept.run(self.listener))
            .map_err(|error| format!("could not start the listener thread: {error}"))
    }
}

struct Authenticated {
    session: Session,
    protocol: Option<String>,
}

fn serve_peer(tcp: TcpStream, accept: &Accept) {
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(accept.limits.handshake_timeout));
    let _ = tcp.set_write_timeout(Some(accept.limits.poll_timeout.max(Duration::from_millis(50))));
    let slot: Arc<Mutex<Option<Authenticated>>> = Arc::new(Mutex::new(None));
    #[allow(clippy::result_large_err)]
    let validated = {
        let slot = slot.clone();
        let verifier = accept.verifier.clone();
        let hub = accept.hub.clone();
        let revoked = accept.revoked.clone();
        move |request: &Request, mut response: Response| -> Result<Response, ErrorResponse> {
            let authenticated = authenticate(request, &verifier).ok().filter(|authenticated| {
                !revoked.is_revoked(&authenticated.session.file, &authenticated.session.session) && hub.has_room(&authenticated.session.file)
            });
            match authenticated {
                Some(authenticated) => {
                    if validated_protocol(&authenticated) {
                        response.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("pdfcraft"));
                    }
                    if let Ok(mut target) = slot.lock() {
                        *target = Some(authenticated);
                    }
                    Ok(response)
                }
                None => {
                    let mut rejected = Response::new(());
                    *rejected.status_mut() = StatusCode::UNAUTHORIZED;
                    Err(rejected.map(|()| Some("unauthorized".to_owned())))
                }
            }
        }
    };
    let config = WebSocketConfig::default().max_message_size(Some(accept.limits.max_frame_bytes)).max_frame_size(Some(accept.limits.max_frame_bytes));
    match accept.tls.as_ref() {
        Some(tls) => {
            if let Ok(connection) = ServerConnection::new(tls.clone()) {
                run_handshake(StreamOwned::new(connection, tcp), validated, &slot, accept, config);
            }
        }
        None => run_handshake(tcp, validated, &slot, accept, config),
    }
}

/// A socket whose read timeout can be shortened once the handshake is over. The TLS stream wraps
/// the TCP socket, so both shapes expose the same setting.
trait SocketTiming: Read + Write {
    fn set_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
}

impl SocketTiming for TcpStream {
    fn set_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(timeout)
    }
}

impl SocketTiming for StreamOwned<ServerConnection, TcpStream> {
    fn set_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.sock.set_read_timeout(timeout)
    }
}

/// Close a socket with the reason a client can show: a revoked session or a room that went away
/// is a policy close, not a dropped connection the page has to guess about.
fn close_with<S>(socket: &mut WebSocket<S>, code: CloseCode, reason: &str)
where
    S: Read + Write,
{
    let _ = socket.close(Some(CloseFrame { code, reason: reason.into() }));
}

fn run_handshake<S, C>(stream: S, callback: C, slot: &Arc<Mutex<Option<Authenticated>>>, accept: &Accept, config: WebSocketConfig)
where
    S: SocketTiming,
    C: tungstenite::handshake::server::Callback,
{
    let Ok(mut socket) = tungstenite::accept_hdr_with_config(stream, callback, Some(config)) else { return };
    let Some(authenticated) = slot.lock().ok().and_then(|mut slot| slot.take()) else { return };
    let session = authenticated.session;
    if accept.revoked.is_revoked(&session.file, &session.session) {
        close_with(&mut socket, CloseCode::Policy, "session revoked");
        return;
    }
    if !accept.hub.has_room(&session.file) {
        close_with(&mut socket, CloseCode::Policy, "room unavailable");
        return;
    }
    let (answers, inbox) = std::sync::mpsc::sync_channel(accept.limits.max_outbound);
    let Ok((room, peer)) = accept.hub.attach(&session, answers) else {
        close_with(&mut socket, CloseCode::Away, "the room is full");
        return;
    };
    let _ = socket.get_mut().set_timeout(Some(accept.limits.poll_timeout));
    serve_socket(&mut socket, &room, peer, &session, &inbox, accept);
    room.detach(peer);
}

fn serve_socket<S>(
    socket: &mut WebSocket<S>,
    room: &RoomWs,
    peer: PeerId,
    session: &Session,
    inbox: &std::sync::mpsc::Receiver<Command>,
    accept: &Accept,
) where
    S: Read + Write,
{
    loop {
        if accept.revoked.is_revoked(&session.file, &session.session) {
            close_with(socket, CloseCode::Policy, "session revoked");
            return;
        }
        let mut keep = true;
        match socket.read() {
            Ok(Message::Text(text)) => keep = deliver(room, peer, session, text.as_bytes(), accept),
            Ok(Message::Binary(bytes)) => keep = deliver(room, peer, session, &bytes, accept),
            Ok(Message::Ping(payload)) => {
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Pong(_) | Message::Frame(_)) => {}
            Ok(Message::Close(_)) => return,
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(_) => return,
        }
        if !keep {
            close_with(socket, CloseCode::Policy, "the room refused the connection");
            return;
        }
        if !drain(socket, inbox, accept) {
            close_with(socket, CloseCode::Away, "the room closed the connection");
            return;
        }
        let _ = socket.flush();
    }
}

/// Queue the peer's answers and say whether the connection stays.
fn drain<S>(socket: &mut WebSocket<S>, inbox: &std::sync::mpsc::Receiver<Command>, accept: &Accept) -> bool
where
    S: Read + Write,
{
    while let Ok(command) = inbox.try_recv() {
        match command {
            Command::Send(body) => {
                if body.len() > accept.limits.max_frame_bytes {
                    return false;
                }
                if socket.send(Message::Binary(body.into())).is_err() {
                    return false;
                }
            }
            Command::Close => return false,
        }
    }
    true
}

/// Rewrite a peer frame with the verified ticket's identity and role, and push it to the room.
///
/// A malformed frame is passed through: the adapter's link answers it with a refusal, which is
/// the same answer a good frame the room cannot accept gets. A frame the ticket's role may not
/// send is refused here, before it reaches the room.
fn deliver(room: &RoomWs, peer: PeerId, session: &Session, body: &[u8], accept: &Accept) -> bool {
    if body.len() > accept.limits.max_frame_bytes {
        return false;
    }
    let frame = match rewrite(body, session) {
        Rewritten::Pass(body) => HostFrame { peer, body },
        Rewritten::Refuse => {
            let refusal = serde_json::json!({
                "type": "refused",
                "kind": "forbidden",
                "message": "the verified session's role may not send that",
            });
            let body = serde_json::to_vec(&refusal).unwrap_or_default();
            room.send(peer, &body);
            return true;
        }
    };
    room.push(frame)
}

enum Rewritten {
    Pass(Vec<u8>),
    Refuse,
}

fn rewrite(body: &[u8], session: &Session) -> Rewritten {
    let Ok(mut value) = serde_json::from_slice::<Value>(body) else { return Rewritten::Pass(body.to_vec()) };
    let Some(object) = value.as_object_mut() else { return Rewritten::Pass(body.to_vec()) };
    match object.get("type").and_then(Value::as_str).unwrap_or_default() {
        "submit" => {
            let access = match session.access() {
                Access::View => "view",
                Access::Comment => "comment",
                Access::Edit => "edit",
            };
            object.insert("access".to_owned(), Value::String(access.to_owned()));
            object.insert("actor".to_owned(), Value::String(session.subject.clone()));
            match serde_json::to_vec(&value) {
                Ok(rewritten) => Rewritten::Pass(rewritten),
                Err(_) => Rewritten::Refuse,
            }
        }
        // Presence is ephemeral and carries no change, so a viewer may publish it too (a page, a
        // selection); only the identity and the role come from the ticket, never from the frame.
        "presence" => {
            let access = match session.access() {
                Access::View => "view",
                Access::Comment => "comment",
                Access::Edit => "edit",
            };
            object.insert("access".to_owned(), Value::String(access.to_owned()));
            object.insert("actor".to_owned(), Value::String(session.subject.clone()));
            match serde_json::to_vec(&value) {
                Ok(rewritten) => Rewritten::Pass(rewritten),
                Err(_) => Rewritten::Refuse,
            }
        }
        "commit" | "publish" | "resolve" => {
            if session.access() == Access::Edit {
                Rewritten::Pass(body.to_vec())
            } else {
                Rewritten::Refuse
            }
        }
        _ => Rewritten::Pass(body.to_vec()),
    }
}

/// The ticket from the handshake: an `Authorization: Bearer` header for a native client, or the
/// `pdfcraft`/`ticket.<jwt>` sub-protocol pair a browser's `WebSocket` may offer. The token never
/// travels in the URL, so no request log carries it.
fn authenticate(request: &Request, verifier: &Verifier) -> Result<Authenticated, ()> {
    if let Some(value) = request.headers().get(AUTHORIZATION).and_then(|value| value.to_str().ok())
        && let Some((scheme, token)) = value.split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        return verifier.verify(token.trim()).map(|session| Authenticated { session, protocol: None }).map_err(|_| ());
    }
    let Some(protocols) = request.headers().get(SEC_WEBSOCKET_PROTOCOL).and_then(|value| value.to_str().ok()) else { return Err(()) };
    let mut has_app = false;
    let mut ticket = None;
    for offer in protocols.split(',').map(str::trim) {
        if offer == "pdfcraft" {
            has_app = true;
        }
        if let Some(token) = offer.strip_prefix("ticket.") {
            ticket = Some(token);
        }
    }
    let Some(token) = ticket else { return Err(()) };
    if !has_app {
        return Err(());
    }
    verifier.verify(token).map(|session| Authenticated { session, protocol: Some("pdfcraft".to_owned()) }).map_err(|_| ())
}

fn validated_protocol(authenticated: &Authenticated) -> bool {
    authenticated.protocol.is_some()
}

/// A server TLS configuration from a PEM certificate chain and a PEM private key. The daemon
/// keeps its own PEM reader rather than another dependency: it walks the labelled blocks and
/// base64-decodes them, which is all a certificate and a key need.
pub fn tls_config(certificate: &Path, key: &Path) -> Result<Arc<ServerConfig>, String> {
    let certificate_text = std::fs::read_to_string(certificate).map_err(|error| format!("could not read {certificate:?}: {error}"))?;
    let key_text = std::fs::read_to_string(key).map_err(|error| format!("could not read {key:?}: {error}"))?;
    let certificates = pem_blocks(&certificate_text, "CERTIFICATE");
    if certificates.is_empty() {
        return Err(format!("{certificate:?} holds no CERTIFICATE block"));
    }
    let certificates: Vec<CertificateDer<'static>> = certificates.into_iter().map(CertificateDer::from).collect();
    let private_key = private_key(&key_text)?;
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, private_key)
        .map_err(|error| format!("the certificate and key do not form a TLS server: {error}"))?;
    Ok(Arc::new(config))
}

fn private_key(text: &str) -> Result<PrivateKeyDer<'static>, String> {
    for label in ["PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"] {
        let mut blocks = pem_blocks(text, label);
        if let Some(der) = blocks.pop() {
            return Ok(match label {
                "RSA PRIVATE KEY" => PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(der)),
                "EC PRIVATE KEY" => PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der)),
                _ => PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der)),
            });
        }
    }
    Err("the key file holds no PRIVATE KEY, RSA PRIVATE KEY or EC PRIVATE KEY block".to_owned())
}

fn pem_blocks(text: &str, label: &str) -> Vec<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&begin) {
        let after = &rest[start + begin.len()..];
        let Some(stop) = after.find(&end) else { break };
        let body: String = after[..stop].chars().filter(|character| !character.is_whitespace()).collect();
        if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(body) {
            blocks.push(der);
        }
        rest = &after[stop + end.len()..];
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::{Rewritten, rewrite};

    #[test]
    fn the_ticket_wins_over_a_frame_s_actor_and_role() {
        let session = crate::auth::Session {
            subject: "user-7".to_owned(),
            file: "file-1".to_owned(),
            app: "pdfcraft".to_owned(),
            role: crate::auth::Role::Viewer,
            session: "session-9".to_owned(),
            expires: 0,
        };
        let frame = serde_json::json!({
            "type": "submit",
            "actor": "somebody-else",
            "access": "edit",
            "change": {"action": "annotation.add"},
        });
        let Rewritten::Pass(body) = rewrite(frame.to_string().as_bytes(), &session) else { panic!("a submit is passed on") };
        let value: serde_json::Value = serde_json::from_slice(&body).expect("rewritten JSON");
        assert_eq!(value["actor"], "user-7");
        assert_eq!(value["access"], "view");
    }

    #[test]
    fn a_viewer_may_not_commit_and_a_junk_frame_is_left_to_the_room() {
        let viewer = crate::auth::Session {
            subject: "user-7".to_owned(),
            file: "file-1".to_owned(),
            app: "pdfcraft".to_owned(),
            role: crate::auth::Role::Viewer,
            session: "session-9".to_owned(),
            expires: 0,
        };
        assert!(matches!(rewrite(br#"{"type":"commit"}"#, &viewer), Rewritten::Refuse));
        assert!(matches!(rewrite(b"not json", &viewer), Rewritten::Pass(_)));
    }
}
