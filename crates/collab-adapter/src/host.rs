//! The hosts that drive a room: the desktop's socket and the browser's page bridge.
//!
//! Increment 1.21 gave the daemon a room loop whose transport is [`RoomLink`]. This module is the
//! transport side on both shells of the app: a desktop host serves a loopback socket, a browser
//! host is fed by the page it is embedded in (the same queue shape as `craft-web-host`'s
//! `postMessage`/`CustomEvent` bridge). Both turn frames into [`Inbound`] and answers back, so
//! join, commit and publication run one loop and one order whichever host carries them.
//!
//! The seam has two halves:
//!
//! - [`HostTransport`] is what a host supplies: the frames it has now ([`poll`](HostTransport::poll)),
//!   a way to write one back ([`send`](HostTransport::send)), and the peers it still has
//!   ([`peers`](HostTransport::peers)). The frames are [`PeerMessage`] and [`RoomMessage`] as
//!   JSON, so a socket frame and a page message are the same bytes.
//! - [`HostLink`] is the [`RoomLink`] the room loop sees. It answers the peer that sent the
//!   message, and when the room accepts a submission it also sends [`RoomMessage::Applied`] to
//!   every other peer, so a participant that did not submit still sees the change and the version
//!   it produced. A peer that has left is skipped: its disconnect is not the room's failure.
//!
//! [`SocketHost`] is the desktop transport (nonblocking loopback TCP, a length-prefixed frame per
//! message, write buffers so a slow peer never blocks the loop). [`BridgeHost`] is the browser
//! transport (two queues per peer) and builds on every target, so the headless tests drive it
//! exactly as the page does. [`HostDriver`] owns the loop and the link and is what a host calls
//! once per frame: it serves the transport and then lets the host's clock tick the forced-commit
//! policy, so neither shell owns a timer of its own.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::apply::{Access, AdapterError};
use crate::change::PdfChange;
use crate::commit::{Cabinet, SaveAnswer};
use crate::room::{CommitPolicy, Inbound, JoinAnswer, Outbound, RoomLink, RoomLoop};
use crate::store::Replayed;

/// The largest message a host accepts from a peer, in bytes. A join's base is a whole document,
/// so this is far above a change's own page bound.
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// A connected participant.
pub type PeerId = u64;

/// One frame a transport delivered: who sent it and its JSON body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFrame {
    pub peer: PeerId,
    pub body: Vec<u8>,
}

/// What a host supplies to the room loop: the frames it has now, a write, and its peers.
///
/// [`send`](Self::send) returning `Ok` for a peer that has gone is deliberate: a participant
/// leaving is the room's normal life, and the link drops the answer rather than the loop.
pub trait HostTransport {
    /// The next frame, or `None` when nothing arrived since the last call.
    fn poll(&mut self) -> Result<Option<HostFrame>, AdapterError>;

    /// Write one answer to `peer`; a peer that has gone is not an error.
    fn send(&mut self, peer: PeerId, body: &[u8]) -> Result<(), AdapterError>;

    /// The peers still connected.
    fn peers(&self) -> Vec<PeerId>;
}

/// The role a peer submits with, as the wire names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessWire {
    View,
    Comment,
    Edit,
}

impl From<Access> for AccessWire {
    fn from(access: Access) -> Self {
        match access {
            Access::View => Self::View,
            Access::Comment => Self::Comment,
            Access::Edit => Self::Edit,
        }
    }
}

impl From<AccessWire> for Access {
    fn from(access: AccessWire) -> Self {
        match access {
            AccessWire::View => Self::View,
            AccessWire::Comment => Self::Comment,
            AccessWire::Edit => Self::Edit,
        }
    }
}

/// What a peer sends the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerMessage {
    /// Apply the committed base and the journal tail after it.
    Join,
    /// One accepted-by-the-client change, with the role the session was admitted with.
    Submit { actor: String, access: AccessWire, change: Value },
    /// Commit now, whether or not the forced-commit policy is due.
    Commit,
    /// Publish what the queue holds, without a new commit.
    Publish,
    /// An operator's resolution of a conflict.
    Resolve { etag: String, version: u64 },
    /// One latest-wins presence value the room relays and never journals (increment 1.33). The
    /// daemon overwrites `actor` and `access` from the ticket, exactly as for a change; `name` is
    /// a display name, never an identity. An empty `payload` clears that kind.
    Presence { actor: String, name: String, access: AccessWire, kind: String, payload: String },
}

impl PeerMessage {
    /// The loop's message, with the change the answer broadcasts when the room accepts it.
    fn into_inbound(self, ms: u64) -> Result<(Inbound, Option<PdfChange>), AdapterError> {
        Ok(match self {
            Self::Join => (Inbound::Join, None),
            Self::Submit { actor, access, change } => {
                let typed = PdfChange::from_value(&change)?;
                (Inbound::Submit { actor, access: access.into(), change: Box::new(typed.clone()), ms }, Some(typed))
            }
            Self::Commit => (Inbound::Commit, None),
            Self::Publish => (Inbound::Publish, None),
            Self::Resolve { etag, version } => (Inbound::Resolve { etag, version }, None),
            // A presence value is relayed by the link, never handed to the room: it is ephemeral
            // and the room's document has nothing to apply.
            Self::Presence { .. } => return Err(AdapterError::Invalid("a presence frame is relayed, not applied".to_owned())),
        })
    }
}

/// One change the join's tail carries, as the wire sends it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TailChange {
    pub version: u64,
    pub actor: String,
    #[serde(default)]
    pub ms: u64,
    pub change: Value,
}

/// What a publication answered, in the shapes the interface shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Publication {
    Committed {
        version: u64,
        etag: String,
    },
    Refused {
        kind: String,
        message: String,
    },
    /// The transport took the base and has not answered yet (the page's `fetch`, increment 1.34).
    Pending,
    Idle,
}

/// What the host sends a peer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RoomMessage {
    /// The committed base and the journal tail after it, so the peer applies what the room has.
    /// `presence` is the room's ephemeral snapshot at the join, so a late joiner draws the carets
    /// and selections that are already here.
    Joined {
        version: u64,
        epoch: u64,
        base: String,
        tail: Vec<TailChange>,
        #[serde(default)]
        presence: Vec<PresenceRecord>,
    },
    /// The change was accepted; `published` is what a forced commit caused.
    Accepted { version: u64, published: Option<Publication> },
    /// Somebody else's accepted change, in the room's order.
    Applied { version: u64, change: Value },
    /// A commit or a publication retry.
    Published { answer: Publication },
    /// The operator's resolution was recorded.
    Resolved,
    /// The room refused the message; the peer stays connected.
    Refused { kind: String, message: String },
    /// Somebody else's latest presence value. An empty `payload` clears that kind.
    Presence { peer: String, name: String, access: AccessWire, kind: String, payload: String },
    /// A participant left: everything they published as presence is gone with them.
    Left { peer: String },
}

/// One presence value a join hands over: the same shape relayed one at a time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresenceRecord {
    pub peer: String,
    pub name: String,
    pub access: AccessWire,
    pub kind: String,
    pub payload: String,
}

/// The refusal's short kind, for a peer that reacts to it without parsing the message.
fn refusal_kind(error: &AdapterError) -> &'static str {
    match error {
        AdapterError::Forbidden | AdapterError::ReadOnly => "forbidden",
        AdapterError::Conflict(_) => "conflict",
        AdapterError::Unsupported(_) => "unsupported",
        AdapterError::Missing(_) | AdapterError::Type(_) | AdapterError::Invalid(_) | AdapterError::OverBound { .. } => "invalid",
        AdapterError::Refused(_) => "refused",
        AdapterError::Open(_) | AdapterError::Encrypted => "unavailable",
        AdapterError::Pending => "pending",
        AdapterError::Live(_) => "live",
    }
}

fn refusal(error: &AdapterError) -> RoomMessage {
    RoomMessage::Refused { kind: refusal_kind(error).to_owned(), message: error.to_string() }
}

fn publication(answer: &SaveAnswer) -> Publication {
    match answer {
        SaveAnswer::Committed(committed) => Publication::Committed { version: committed.version, etag: committed.etag.clone() },
        SaveAnswer::Refused(error) => Publication::Refused { kind: refusal_kind(error).to_owned(), message: error.to_string() },
        SaveAnswer::Pending => Publication::Pending,
        SaveAnswer::Idle => Publication::Idle,
    }
}

fn joined(answer: &JoinAnswer, presence: Vec<PresenceRecord>) -> RoomMessage {
    let tail = answer
        .tail
        .iter()
        .map(|record: &Replayed| TailChange { version: record.version, actor: record.actor.clone(), ms: record.ms, change: record.change.to_value() })
        .collect();
    RoomMessage::Joined {
        version: answer.version,
        epoch: answer.epoch,
        base: base64::engine::general_purpose::STANDARD.encode(&answer.base),
        tail,
        presence,
    }
}

/// The [`RoomLink`] a host hands the room loop: frames in, answers and accepted changes out.
pub struct HostLink<H: HostTransport> {
    host: H,
    /// The acceptance time the host's clock gives a submission; see [`HostLink::set_now`].
    now_ms: u64,
    /// The peer whose message is being answered.
    answering: Option<PeerId>,
    /// Changes a peer submitted and the room accepted, in the room's order: the window that hosts
    /// the room reads them here and shows them (it is not a peer, so no `Applied` frame is sent to
    /// it). A change the host submits itself never lands here — it is applied by the caller.
    accepted: Vec<(u64, PdfChange)>,
    /// The room's ephemeral presence, latest-wins per peer and kind, keyed by the peer's identity:
    /// the host relays it and the join's snapshot carries it; nothing here is journaled.
    presence: BTreeMap<PeerId, PresenceState>,
    /// The peers the last read saw, so a peer that left is noticed and its presence removed.
    known: Vec<PeerId>,
}

/// One peer's latest presence values, as the room relays them.
struct PresenceState {
    actor: String,
    name: String,
    access: AccessWire,
    kinds: BTreeMap<String, String>,
}

impl<H: HostTransport> HostLink<H> {
    pub fn new(host: H) -> Self {
        Self { host, now_ms: 0, answering: None, accepted: Vec::new(), presence: BTreeMap::new(), known: Vec::new() }
    }

    /// The changes a peer submitted since the last call, with their accepted versions, oldest
    /// first. The host window applies them to its own replica, so it shows what the room accepted.
    pub fn take_accepted(&mut self) -> Vec<(u64, PdfChange)> {
        std::mem::take(&mut self.accepted)
    }

    /// Send a change the host itself accepted to every connected peer, in the room's order. The
    /// host is not a peer, so its own submission has no frame of its own to answer; the others
    /// still see it exactly as they see each other's.
    pub fn broadcast(&mut self, version: u64, change: &PdfChange) -> Result<(), AdapterError> {
        let applied = RoomMessage::Applied { version, change: change.to_value() };
        let peers = self.host.peers();
        for peer in peers {
            // A peer that left is skipped, exactly as for a broadcast answer.
            let _ = self.deliver(peer, &applied);
        }
        Ok(())
    }

    /// The host's clock for the submission in flight. A host driver sets it before serving, so
    /// the forced-commit policy measures the same time the tick will.
    pub fn set_now(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    /// The transport behind the link, for the host's own state (metrics, a socket's address).
    pub fn host(&self) -> &H {
        &self.host
    }

    /// The transport behind the link, mutably, for a host that attaches a peer between reads.
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    fn deliver(&mut self, peer: PeerId, message: &RoomMessage) -> Result<(), AdapterError> {
        let body = serde_json::to_vec(message).map_err(|error| AdapterError::Invalid(format!("the answer cannot be written: {error}")))?;
        self.host.send(peer, &body)
    }

    /// Relay one presence value to every other connected peer, and keep it for the next join.
    /// The sender does not get its own value back: it already draws it locally.
    fn relay_presence(&mut self, from: PeerId, message: PeerMessage) -> Result<(), AdapterError> {
        let PeerMessage::Presence { actor, name, access, kind, payload } = message else { return Ok(()) };
        {
            let state = self.presence.entry(from).or_insert_with(|| PresenceState {
                actor: actor.clone(),
                name: name.clone(),
                access,
                kinds: BTreeMap::new(),
            });
            state.actor = actor.clone();
            state.name = name.clone();
            state.access = access;
            if payload.is_empty() {
                state.kinds.remove(&kind);
            } else {
                state.kinds.insert(kind.clone(), payload.clone());
            }
        }
        let relayed = RoomMessage::Presence { peer: actor, name, access, kind, payload };
        for other in self.host.peers() {
            if other == from {
                continue;
            }
            // A peer that left between the poll and the relay is skipped, as for a broadcast.
            let _ = self.deliver(other, &relayed);
        }
        Ok(())
    }

    /// Remove a peer that left from the presence snapshot and tell the ones that stayed, so a
    /// caret does not outlive the reader it belonged to. Also remembers the peers it saw, which
    /// is how a departure is noticed at all: the transport only says who is still here.
    fn reap(&mut self) -> Result<(), AdapterError> {
        let peers = self.host.peers();
        let gone: Vec<PeerId> = self.known.iter().copied().filter(|peer| !peers.contains(peer)).collect();
        for peer in gone {
            let Some(state) = self.presence.remove(&peer) else { continue };
            let left = RoomMessage::Left { peer: state.actor };
            for other in &peers {
                let _ = self.deliver(*other, &left);
            }
        }
        self.known = peers;
        Ok(())
    }

    /// The room's presence snapshot, for a joining peer: one record per peer and kind.
    fn snapshot(&self) -> Vec<PresenceRecord> {
        let mut records = Vec::new();
        for state in self.presence.values() {
            for (kind, payload) in &state.kinds {
                records.push(PresenceRecord {
                    peer: state.actor.clone(),
                    name: state.name.clone(),
                    access: state.access,
                    kind: kind.clone(),
                    payload: payload.clone(),
                });
            }
        }
        records
    }
}

impl<H: HostTransport> RoomLink for HostLink<H> {
    fn next(&mut self) -> Result<Option<Inbound>, AdapterError> {
        self.reap()?;
        loop {
            let Some(frame) = self.host.poll()? else { return Ok(None) };
            let parsed = serde_json::from_slice::<PeerMessage>(&frame.body)
                .map_err(|error| AdapterError::Invalid(format!("the peer sent a frame the room cannot read: {error}")));
            match parsed {
                Ok(message @ PeerMessage::Presence { .. }) => {
                    // Presence is the link's business: relay it and keep reading, so one
                    // participant's caret never delays another's change.
                    self.relay_presence(frame.peer, message)?;
                }
                Ok(message) => match message.into_inbound(self.now_ms) {
                    Ok((inbound, _)) => {
                        self.answering = Some(frame.peer);
                        return Ok(Some(inbound));
                    }
                    // A change the room cannot accept is the peer's refusal, not the loop's
                    // failure: answer it and keep serving the other peers.
                    Err(error) => self.deliver(frame.peer, &refusal(&error))?,
                },
                // A frame the room cannot read or a change it cannot accept is the peer's
                // refusal, not the loop's failure: answer it and keep serving the other peers.
                Err(error) => self.deliver(frame.peer, &refusal(&error))?,
            }
        }
    }

    fn send(&mut self, outbound: Outbound) -> Result<(), AdapterError> {
        let Some(peer) = self.answering.take() else {
            return Err(AdapterError::Invalid("the room answered a message no link delivered".to_owned()));
        };
        match outbound {
            Outbound::Joined(answer) => self.deliver(peer, &joined(&answer, self.snapshot())),
            Outbound::Accepted { version, published, change } => {
                self.accepted.push((version, (*change).clone()));
                let applied = RoomMessage::Applied { version, change: change.to_value() };
                for other in self.host.peers() {
                    if other == peer {
                        continue;
                    }
                    // A peer that left between the poll and the broadcast is skipped; the
                    // room keeps serving the ones that stayed.
                    let _ = self.deliver(other, &applied);
                }
                self.deliver(peer, &RoomMessage::Accepted { version, published: published.map(|answer| publication(&answer)) })
            }
            Outbound::Published(answer) => self.deliver(peer, &RoomMessage::Published { answer: publication(&answer) }),
            Outbound::Resolved => self.deliver(peer, &RoomMessage::Resolved),
            Outbound::Refused(error) => self.deliver(peer, &refusal(&error)),
        }
    }
}

/// What one host pump did.
#[derive(Debug)]
pub struct Served {
    /// Messages the link delivered to the loop.
    pub handled: usize,
    /// The publication a forced commit caused on this tick, when the policy was due.
    pub committed: Option<SaveAnswer>,
}

/// The room, its link and the host's clock in one object: a host calls [`pump`](Self::pump) once
/// per frame with its own milliseconds, and the forced-commit policy ticks on that clock.
pub struct HostDriver<C: Cabinet, H: HostTransport> {
    room: RoomLoop<C>,
    link: HostLink<H>,
}

impl<C: Cabinet, H: HostTransport> HostDriver<C, H> {
    pub fn new(room: RoomLoop<C>, host: H) -> Self {
        Self { room, link: HostLink::new(host) }
    }

    /// The forced-commit policy this host chose (the room's default until called).
    pub fn set_policy(&mut self, policy: CommitPolicy) {
        self.room.set_policy(policy);
    }

    pub fn room(&self) -> &RoomLoop<C> {
        &self.room
    }

    pub fn room_mut(&mut self) -> &mut RoomLoop<C> {
        &mut self.room
    }

    pub fn transport(&self) -> &H {
        self.link.host()
    }

    pub fn transport_mut(&mut self) -> &mut H {
        self.link.host_mut()
    }

    /// The changes a peer submitted since the last call, with their accepted versions: the window
    /// that hosts the room applies them to its own replica after [`pump`](Self::pump).
    pub fn take_accepted(&mut self) -> Vec<(u64, PdfChange)> {
        self.link.take_accepted()
    }

    /// Send a change the host itself accepted to every connected peer, in the room's order.
    pub fn broadcast(&mut self, version: u64, change: &PdfChange) -> Result<(), AdapterError> {
        self.link.broadcast(version, change)
    }

    /// Serve every message the transport has now, then let the host's clock tick the room. The
    /// join, its commit and the publication it queued all run inside the one loop; a message a
    /// peer sent while the timer ran is served on the next pump.
    pub fn pump(&mut self, now_ms: u64) -> Result<Served, AdapterError> {
        self.link.set_now(now_ms);
        let handled = self.room.serve(&mut self.link)?;
        let committed = self.room.tick(now_ms);
        Ok(Served { handled, committed })
    }
}

/// The browser host: one queue pair per peer, filled by the page's bridge and drained once a
/// frame. It builds on every target, so a headless test drives exactly the path the page does.
pub struct BridgeHost {
    inbox: Receiver<HostFrame>,
    from_peers: Sender<HostFrame>,
    peers: BTreeMap<PeerId, Sender<Vec<u8>>>,
    next: PeerId,
}

impl Default for BridgeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeHost {
    pub fn new() -> Self {
        let (from_peers, inbox) = std::sync::mpsc::channel();
        Self { inbox, from_peers, peers: BTreeMap::new(), next: 1 }
    }

    /// The host's end of one participant's bridge: the page attaches a peer when it connects.
    pub fn attach(&mut self) -> BridgePeer {
        let (to_peer, from_host) = std::sync::mpsc::channel();
        let id = self.next;
        self.next = self.next.saturating_add(1);
        self.peers.insert(id, to_peer);
        BridgePeer { id, to_host: self.from_peers.clone(), from_host }
    }
}

impl HostTransport for BridgeHost {
    fn poll(&mut self) -> Result<Option<HostFrame>, AdapterError> {
        match self.inbox.try_recv() {
            Ok(frame) => Ok(Some(frame)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(AdapterError::Live("the page bridge closed".to_owned())),
        }
    }

    fn send(&mut self, peer: PeerId, body: &[u8]) -> Result<(), AdapterError> {
        let gone = self.peers.get(&peer).is_some_and(|sender| sender.send(body.to_vec()).is_err());
        if gone {
            self.peers.remove(&peer);
        }
        Ok(())
    }

    fn peers(&self) -> Vec<PeerId> {
        self.peers.keys().copied().collect()
    }
}

/// The participant's end of the browser bridge: the shell writes the page's frames and reads the
/// room's answers. The methods are the wire, so a shell that has a `pdfcraft:session` message
/// forwards it without naming a change type.
pub struct BridgePeer {
    id: PeerId,
    to_host: Sender<HostFrame>,
    from_host: Receiver<Vec<u8>>,
}

impl BridgePeer {
    pub fn id(&self) -> PeerId {
        self.id
    }

    /// Apply the committed base and the journal tail after it.
    pub fn join(&self) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Join)
    }

    /// Submit one accepted-by-the-client change with the role the session was admitted with.
    pub fn submit(&self, actor: &str, access: Access, change: &PdfChange) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Submit { actor: actor.to_owned(), access: access.into(), change: change.to_value() })
    }

    /// Commit now.
    pub fn commit(&self) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Commit)
    }

    /// Publish what the queue holds, without a new commit.
    pub fn publish(&self) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Publish)
    }

    /// Record an operator's resolution of a conflict.
    pub fn resolve(&self, etag: &str, version: u64) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Resolve { etag: etag.to_owned(), version })
    }

    /// Publish one latest-wins presence value: the display name, the app-chosen kind and its
    /// payload (an empty payload clears the kind). The room relays it and never journals it.
    pub fn presence(&self, name: &str, kind: &str, payload: &[u8]) -> Result<(), AdapterError> {
        use base64::Engine as _;
        let payload = base64::engine::general_purpose::STANDARD.encode(payload);
        self.send(&PeerMessage::Presence { actor: String::new(), name: name.to_owned(), access: AccessWire::View, kind: kind.to_owned(), payload })
    }

    /// The next answer, waiting at most `timeout`.
    pub fn receive(&self, timeout: Duration) -> Option<RoomMessage> {
        let body = self.from_host.recv_timeout(timeout).ok()?;
        serde_json::from_slice(&body).ok()
    }

    /// Every answer already waiting, oldest first.
    pub fn drain(&self) -> Vec<RoomMessage> {
        let mut answers = Vec::new();
        while let Ok(body) = self.from_host.try_recv() {
            if let Ok(answer) = serde_json::from_slice(&body) {
                answers.push(answer);
            }
        }
        answers
    }

    fn send(&self, message: &PeerMessage) -> Result<(), AdapterError> {
        let body = serde_json::to_vec(message).map_err(|error| AdapterError::Invalid(format!("the message cannot be written: {error}")))?;
        self.to_host.send(HostFrame { peer: self.id, body }).map_err(|_| AdapterError::Live("the page bridge closed".to_owned()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use socket::SocketHost;

#[cfg(not(target_arch = "wasm32"))]
mod socket {
    //! The desktop host: a nonblocking loopback socket, one length-prefixed JSON frame per message.

    use std::collections::{BTreeMap, VecDeque};
    use std::io::{ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};

    use super::{HostFrame, HostTransport, MAX_FRAME_BYTES, PeerId, RoomMessage};
    use crate::apply::AdapterError;

    /// How much one read takes before the next poll; large enough for a small frame, the loop
    /// repeats while the socket has more.
    const READ_CHUNK: usize = 64 * 1024;

    /// How much one peer may have waiting for a socket that stopped reading: one full frame plus
    /// the slack an answer needs. A peer past it is dropped, so repeated joins cannot grow the
    /// host's memory without limit.
    const MAX_PENDING_BYTES: usize = MAX_FRAME_BYTES + 4 * 1024 * 1024;

    struct Connection {
        stream: TcpStream,
        read: Vec<u8>,
        write: Vec<u8>,
        /// The peer may still send and receive; the two halves close independently, so a peer that
        /// shuts its write half still gets the answers to the frames it completed.
        read_open: bool,
        write_open: bool,
        /// Frames from this peer are queued for an answer: a peer that shut its write half stays
        /// until the room has answered all of them.
        keep: bool,
    }

    /// The desktop side of the room: peers dial a loopback socket and speak the same JSON frames
    /// the page bridge carries. Nothing here blocks the room loop: a partial read waits for the
    /// next poll, and a write that the socket cannot take yet stays in the peer's buffer.
    pub struct SocketHost {
        listener: TcpListener,
        connections: BTreeMap<PeerId, Connection>,
        ready: VecDeque<HostFrame>,
        next: PeerId,
    }

    impl SocketHost {
        /// Listen on `addr`; `127.0.0.1:0` picks a free loopback port (the desktop shell reports
        /// the chosen address to the session it invites).
        pub fn listen(addr: SocketAddr) -> Result<Self, AdapterError> {
            let listener =
                TcpListener::bind(addr).map_err(|error| AdapterError::Live(format!("the room's socket could not bind {addr}: {error}")))?;
            listener.set_nonblocking(true).map_err(|error| AdapterError::Live(format!("the room's socket is not nonblocking: {error}")))?;
            Ok(Self { listener, connections: BTreeMap::new(), ready: VecDeque::new(), next: 1 })
        }

        /// The address peers dial.
        pub fn local_addr(&self) -> Result<SocketAddr, AdapterError> {
            self.listener.local_addr().map_err(|error| AdapterError::Live(format!("the room's socket has no address: {error}")))
        }

        fn accept(&mut self) -> Result<(), AdapterError> {
            loop {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(true).map_err(|error| AdapterError::Live(format!("the peer's socket is not nonblocking: {error}")))?;
                        let id = self.next;
                        self.next = self.next.saturating_add(1);
                        self.connections
                            .insert(id, Connection { stream, read: Vec::new(), write: Vec::new(), read_open: true, write_open: true, keep: false });
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
                    Err(error) => return Err(AdapterError::Live(format!("the room's socket could not accept: {error}"))),
                }
            }
        }

        fn exchange(&mut self) {
            for connection in self.connections.values_mut() {
                flush(connection);
                fill(connection);
            }
            let mut frames = Vec::new();
            for (id, connection) in self.connections.iter_mut() {
                // One read offset per connection: frames are taken without shifting the buffer,
                // and the consumed bytes leave it once, after the batch.
                let mut start = 0;
                let mut taken = 0;
                while let Some(body) = take_frame(connection, &mut start) {
                    frames.push(HostFrame { peer: *id, body });
                    taken += 1;
                }
                if start > 0 {
                    connection.read.drain(..start);
                }
                if taken > 0 {
                    connection.keep = true;
                }
            }
            self.ready.extend(frames);
            // A peer that shut its write half is kept until its answers are flushed, so the frames
            // it completed before the shutdown are still answered.
            self.connections
                .retain(|_, connection| connection.write_open && (connection.read_open || !connection.write.is_empty() || connection.keep));
        }
    }

    fn flush(connection: &mut Connection) {
        while !connection.write.is_empty() && connection.write_open {
            match connection.stream.write(&connection.write) {
                Ok(0) => connection.write_open = false,
                Ok(written) => {
                    connection.write.drain(..written);
                }
                // A nonblocking socket that cannot take the rest yet keeps the buffer; the next
                // poll flushes it.
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => break,
                Err(_) => connection.write_open = false,
            }
        }
    }

    fn fill(connection: &mut Connection) {
        let mut chunk = [0u8; READ_CHUNK];
        while connection.read_open {
            // Stop at one complete frame: the exchange extracts it before the next read, so a batch
            // of small frames cannot accumulate past the per-frame bound.
            if frame_ready(&connection.read) {
                break;
            }
            match connection.stream.read(&mut chunk) {
                Ok(0) => {
                    // The peer shut its write half. Its complete frames are still answered;
                    // `exchange` keeps the write half until the buffer is flushed.
                    connection.read_open = false;
                }
                Ok(read) => connection.read.extend_from_slice(&chunk[..read]),
                // A nonblocking socket says "not now" rather than failing.
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => break,
                Err(_) => {
                    connection.read_open = false;
                    connection.write_open = false;
                }
            }
        }
    }

    /// Whether the buffer holds all of one frame, or enough of its header to know it is over the
    /// bound (which `take_frame` then refuses).
    fn frame_ready(read: &[u8]) -> bool {
        if read.len() < 4 {
            return false;
        }
        let len = u32::from_be_bytes([read[0], read[1], read[2], read[3]]) as usize;
        len > MAX_FRAME_BYTES || read.len() >= 4 + len
    }

    fn take_frame(connection: &mut Connection, start: &mut usize) -> Option<Vec<u8>> {
        let pending = connection.read.len().saturating_sub(*start);
        if pending < 4 {
            return None;
        }
        let len = u32::from_be_bytes([connection.read[*start], connection.read[*start + 1], connection.read[*start + 2], connection.read[*start + 3]])
            as usize;
        if len > MAX_FRAME_BYTES {
            // A frame bigger than the bound is not a message the room reads; the peer is dropped
            // rather than buffered without limit.
            connection.read_open = false;
            connection.write_open = false;
            connection.read.clear();
            *start = 0;
            return None;
        }
        if pending < 4 + len {
            return None;
        }
        let body = connection.read[*start + 4..*start + 4 + len].to_vec();
        *start += 4 + len;
        Some(body)
    }

    impl HostTransport for SocketHost {
        fn poll(&mut self) -> Result<Option<HostFrame>, AdapterError> {
            if let Some(frame) = self.ready.pop_front() {
                return Ok(Some(frame));
            }
            self.accept()?;
            self.exchange();
            Ok(self.ready.pop_front())
        }

        fn send(&mut self, peer: PeerId, body: &[u8]) -> Result<(), AdapterError> {
            // Whether this peer still has queued frames of its own after this answer: a peer that
            // half-closed is only releasable once none are left.
            let more = self.ready.iter().any(|frame| frame.peer == peer);
            let Some(connection) = self.connections.get_mut(&peer) else { return Ok(()) };
            if !connection.write_open {
                return Ok(());
            }
            let answer = if body.len() > MAX_FRAME_BYTES {
                // A frame the socket cannot carry is refused in words, not dropped: a join answer
                // for a document too large for one frame would otherwise report success and never
                // arrive, and a retry would repeat it.
                serde_json::to_vec(&RoomMessage::Refused {
                    kind: "unavailable".to_owned(),
                    message: format!(
                        "the answer is {} bytes, over the {MAX_FRAME_BYTES} one frame carries; this document needs a transfer that the socket does not have yet",
                        body.len()
                    ),
                })
                .map_err(|error| AdapterError::Invalid(format!("the refusal cannot be written: {error}")))?
            } else {
                body.to_vec()
            };
            let span = 4 + answer.len();
            if connection.write.len().saturating_add(span) > MAX_PENDING_BYTES {
                // The peer stopped reading and its pending output is over the bound: drop it
                // rather than grow the host's memory, and keep serving the others.
                connection.write_open = false;
                connection.write.clear();
                return Ok(());
            }
            connection.write.extend_from_slice(&u32::try_from(answer.len()).unwrap_or(u32::MAX).to_be_bytes());
            connection.write.extend_from_slice(&answer);
            connection.keep = more;
            flush(connection);
            Ok(())
        }

        fn peers(&self) -> Vec<PeerId> {
            self.connections.keys().copied().collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// A host the test scripts: the peers it lists, the frames it hands over and the answers it
    /// was sent, so the link's relay can be read without a socket.
    #[derive(Default)]
    struct ScriptHost {
        peers: Vec<PeerId>,
        frames: VecDeque<HostFrame>,
        sent: Vec<(PeerId, RoomMessage)>,
    }

    impl ScriptHost {
        fn push(&mut self, peer: PeerId, message: &PeerMessage) {
            let body = serde_json::to_vec(message).expect("the frame writes");
            self.frames.push_back(HostFrame { peer, body });
        }

        fn answers(&self, peer: PeerId) -> Vec<&RoomMessage> {
            self.sent.iter().filter(|(to, _)| *to == peer).map(|(_, message)| message).collect()
        }
    }

    impl HostTransport for ScriptHost {
        fn poll(&mut self) -> Result<Option<HostFrame>, AdapterError> {
            Ok(self.frames.pop_front())
        }

        fn send(&mut self, peer: PeerId, body: &[u8]) -> Result<(), AdapterError> {
            let message = serde_json::from_slice(body).map_err(|error| AdapterError::Invalid(format!("the answer cannot be read: {error}")))?;
            self.sent.push((peer, message));
            Ok(())
        }

        fn peers(&self) -> Vec<PeerId> {
            self.peers.clone()
        }
    }

    fn presence(actor: &str, name: &str, kind: &str, payload: &[u8]) -> PeerMessage {
        use base64::Engine as _;
        PeerMessage::Presence {
            actor: actor.to_owned(),
            name: name.to_owned(),
            access: AccessWire::Edit,
            kind: kind.to_owned(),
            payload: base64::engine::general_purpose::STANDARD.encode(payload),
        }
    }

    #[test]
    fn presence_is_relayed_without_reaching_the_room_and_leaves_with_its_peer() {
        let mut host = ScriptHost { peers: vec![1, 2], ..ScriptHost::default() };
        host.push(1, &presence("ada", "Ada", "pdf.caret", b"{\"page\":0,\"offset\":[10.0,20.0]}"));
        let mut link = HostLink::new(host);
        assert!(link.next().expect("the link reads").is_none(), "presence is relayed, not handed to the room");
        {
            let answers = link.host().answers(2);
            assert_eq!(answers.len(), 1, "the other peer hears it");
            assert!(matches!(answers[0], RoomMessage::Presence { peer, kind, .. } if peer.as_str() == "ada" && kind.as_str() == "pdf.caret"));
            assert!(link.host().answers(1).is_empty(), "the sender does not get its own value back");
        }

        // A late joiner's answer carries the room's presence snapshot.
        link.host_mut().push(2, &PeerMessage::Join);
        assert!(matches!(link.next().expect("the link reads"), Some(Inbound::Join)));
        let answer = JoinAnswer { version: 0, epoch: 0, base: Vec::new(), tail: Vec::new() };
        link.send(Outbound::Joined(answer)).expect("the join is answered");
        match link.host().answers(2).last() {
            Some(RoomMessage::Joined { presence, .. }) => {
                assert_eq!(presence.len(), 1, "the joiner sees the caret that is already here");
                assert_eq!(presence[0].peer, "ada");
            }
            other => panic!("expected a join answer, got {other:?}"),
        }

        // The peer leaves: the ones that stayed are told, so no caret outlives its reader.
        link.host_mut().peers = vec![2];
        assert!(link.next().expect("the link reads").is_none());
        match link.host().answers(2).last() {
            Some(RoomMessage::Left { peer }) => assert_eq!(peer, "ada"),
            other => panic!("expected a leave, got {other:?}"),
        }
    }
}
