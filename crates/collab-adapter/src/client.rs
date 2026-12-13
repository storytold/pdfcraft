//! The page's half of the daemon's wire: a room client over one WebSocket (increment 1.31).
//!
//! Increments 1.21–1.30 put the authoritative room behind a daemon whose frames are the adapter's
//! own [`PeerMessage`]/[`RoomMessage`] JSON. The desktop shell drives its own loop and the page
//! bridge carries a room the page *hosts*; what neither had is the page as a *client* of a room
//! somebody else hosts. This module is that half: a transport-agnostic driver that joins with the
//! cabinet's ticket, submits a change, commits, and turns the daemon's answers back into typed
//! events. The transport is the shell's ([`ClientTransport`]): the browser supplies a `web-sys`
//! `WebSocket` (`apps/pdfcraft-web`), a headless test a `tungstenite` socket, and both carry the
//! same bytes.
//!
//! The daemon is the authority. A client does not decide whether it may write: [`submit`](RoomClient::submit),
//! [`commit`](RoomClient::commit) and the rest always put the frame on the wire, and the daemon
//! rewrites `actor`/`access` from the ticket and refuses a role it does not admit. [`may_change`](RoomClient::may_change)
//! is the *interface's* gate (it greys a viewer's tools), not a substitute for the server's.
//!
//! A join answers the committed base and the journal tail after it, so a reconnecting page catches
//! up without a second channel; an accepted submission is answered to its author as
//! [`Accepted`](ClientEvent::Accepted) and broadcast to everybody else as
//! [`Applied`](ClientEvent::Applied). A stale commit reaches the client as
//! [`Published`](ClientEvent::Published) with a `conflict` refusal, and a revoked or closed
//! connection as [`Closed`](ClientEvent::Closed) with the socket's reason when it has one.

use base64::Engine as _;

use crate::apply::{Access, AdapterError};
use crate::change::PdfChange;
use crate::host::{PeerMessage, PresenceRecord, Publication, RoomMessage};

/// One change a join's tail carries, read into the projection.
#[derive(Clone, Debug, PartialEq)]
pub struct JoinedChange {
    pub version: u64,
    pub actor: String,
    pub ms: u64,
    pub change: PdfChange,
}

/// One latest-wins presence value the room relayed, with its payload read back from the wire.
#[derive(Clone, Debug, PartialEq)]
pub struct PresenceValue {
    /// The session's identifier for the person the value belongs to.
    pub peer: String,
    /// Their display name, never an identity.
    pub name: String,
    /// What they may do here, as the room's ticket granted it.
    pub access: Access,
    /// The app-chosen kind (`pdf.page`, `pdf.caret`, `selection`, …).
    pub kind: String,
    /// The payload; empty clears the kind.
    pub payload: Vec<u8>,
}

impl PresenceValue {
    fn from_record(record: PresenceRecord) -> Self {
        let payload = base64::engine::general_purpose::STANDARD.decode(record.payload).unwrap_or_default();
        PresenceValue { peer: record.peer, name: record.name, access: record.access.into(), kind: record.kind, payload }
    }
}

/// What a room client reads from its transport.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    /// The room accepted the join: its committed base and the journal after it. `presence` is the
    /// room's ephemeral snapshot at the join, so the window draws the carets already here.
    Joined { version: u64, epoch: u64, base: Vec<u8>, tail: Vec<JoinedChange>, presence: Vec<PresenceValue> },
    /// The room accepted this client's own submission.
    Accepted { version: u64, published: Option<Publication> },
    /// Somebody else's submission the room accepted, in the room's order.
    Applied { version: u64, change: Box<PdfChange> },
    /// A commit or a publication retry finished (a `conflict` here is the cabinet's `409`).
    Published(Publication),
    /// The operator's conflict resolution was recorded.
    Resolved,
    /// The room refused a message; the connection stays open.
    Refused { kind: String, message: String },
    /// Somebody else's latest presence value. An empty payload clears that kind.
    Presence(PresenceValue),
    /// A participant left; everything they published as presence is gone with them.
    Left { peer: String },
    /// The transport closed; `reason` is the socket's close frame when it carried one.
    Closed { reason: Option<String> },
}

/// What a socket is doing: a page's `WebSocket` connects asynchronously, so a join written right
/// after opening waits in the transport instead of failing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStatus {
    Connecting,
    Open,
    Closed,
}

/// The shell's socket beneath [`RoomClient`]: frames in, one frame out, and its state.
///
/// [`send`](Self::send) takes one JSON body without a length: a WebSocket message is already
/// framed, and the desktop `SocketHost`'s four-byte prefix is that host's own wire, not this one.
pub trait ClientTransport {
    /// Write one frame to the room. A transport that is still connecting may queue it (the
    /// browser does: `WebSocket.send` throws while the socket is `CONNECTING`).
    fn send(&mut self, body: &[u8]) -> Result<(), AdapterError>;
    /// The next frame the room sent, or `None` when none arrived since the last call.
    fn poll(&mut self) -> Result<Option<Vec<u8>>, AdapterError>;
    /// Whether the socket is connecting, open or closed.
    fn status(&self) -> LinkStatus;
    /// The close frame's reason, when the socket reported one.
    fn close_reason(&self) -> Option<String>;
}

/// A boxed transport is a transport: the shell decides the socket at run time (a `web-sys`
/// `WebSocket` in the browser, a `tungstenite` one in a headless test), and the window holds one
/// [`RoomClient`](crate::ClientRoom) whichever it was.
impl<T: ClientTransport + ?Sized> ClientTransport for Box<T> {
    fn send(&mut self, body: &[u8]) -> Result<(), AdapterError> {
        (**self).send(body)
    }

    fn poll(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
        (**self).poll()
    }

    fn status(&self) -> LinkStatus {
        (**self).status()
    }

    fn close_reason(&self) -> Option<String> {
        (**self).close_reason()
    }
}

/// The most events one [`pump`](RoomClient::pump) returns before yielding to the frame loop.
const MAX_EVENTS: usize = 256;

/// One page's client of one hosted room.
pub struct RoomClient<T: ClientTransport> {
    link: T,
    /// The role the cabinet's ticket names; the daemon is the authority and rewrites it.
    role: Access,
    /// The last version the room reported.
    version: u64,
    /// Whether the join answer has arrived.
    joined: bool,
    /// Whether [`ClientEvent::Closed`] was already returned.
    closed: bool,
}

impl<T: ClientTransport> RoomClient<T> {
    /// Wrap an opened transport. The ticket already bound the socket to one file and role; `role`
    /// is what the interface draws (a viewer's tools stay greyed) and never widens what is sent.
    pub fn new(link: T, role: Access) -> Self {
        Self { link, role, version: 0, joined: false, closed: false }
    }

    /// The role the interface knows; the daemon's ticket is the authority.
    pub const fn role(&self) -> Access {
        self.role
    }

    /// The last version the room reported.
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Whether the join answer has arrived.
    pub const fn joined(&self) -> bool {
        self.joined
    }

    /// Whether the socket still carries frames.
    pub fn is_open(&self) -> bool {
        self.link.status() == LinkStatus::Open
    }

    /// Whether the socket is still connecting.
    pub fn is_connecting(&self) -> bool {
        self.link.status() == LinkStatus::Connecting
    }

    /// The interface's gate for a change, from the role the page was opened with.
    pub fn may_change(&self, change: &PdfChange) -> bool {
        self.role.may_change(change)
    }

    /// Ask the room for its committed base and the journal after it.
    pub fn join(&mut self) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Join)
    }

    /// Submit one change. Sent whatever the role says: the daemon overwrites `actor`/`access`
    /// from the ticket and refuses a role that may not write, which is the contract this client
    /// must prove.
    pub fn submit(&mut self, actor: &str, change: &PdfChange) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Submit { actor: actor.to_owned(), access: self.role.into(), change: change.to_value() })
    }

    /// Commit now, whether or not the room's forced-commit policy is due.
    pub fn commit(&mut self) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Commit)
    }

    /// Publish what the room's queue holds, without a new commit.
    pub fn publish(&mut self) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Publish)
    }

    /// Ask the operator's resolution of a conflict: the copy the cabinet holds and its version.
    pub fn resolve(&mut self, etag: &str, version: u64) -> Result<(), AdapterError> {
        self.send(&PeerMessage::Resolve { etag: etag.to_owned(), version })
    }

    /// Publish one latest-wins presence value: the display name, the app-chosen kind and its
    /// payload (an empty payload clears the kind). The daemon overwrites the actor and the access
    /// from the ticket, so a peer cannot claim to be somebody else.
    pub fn presence(&mut self, name: &str, kind: &str, payload: &[u8]) -> Result<(), AdapterError> {
        let payload = base64::engine::general_purpose::STANDARD.encode(payload);
        self.send(&PeerMessage::Presence { actor: String::new(), name: name.to_owned(), access: self.role.into(), kind: kind.to_owned(), payload })
    }

    /// Read every frame the transport has now, then report a close once. A frame the room cannot
    /// have sent is a protocol error, not a silent skip.
    pub fn pump(&mut self) -> Result<Vec<ClientEvent>, AdapterError> {
        let mut events: Vec<ClientEvent> = Vec::new();
        while events.len() < MAX_EVENTS
            && let Some(body) = self.link.poll()?
        {
            let message: RoomMessage = serde_json::from_slice(&body)
                .map_err(|error| AdapterError::Invalid(format!("the room sent a frame the client cannot read: {error}")))?;
            self.accept(message, &mut events)?;
        }
        if self.link.status() == LinkStatus::Closed && !self.closed && events.len() < MAX_EVENTS {
            self.closed = true;
            events.push(ClientEvent::Closed { reason: self.link.close_reason() });
        }
        Ok(events)
    }

    fn send(&mut self, message: &PeerMessage) -> Result<(), AdapterError> {
        let body = serde_json::to_vec(message).map_err(|error| AdapterError::Invalid(format!("the frame cannot be written: {error}")))?;
        self.link.send(&body)
    }

    fn accept(&mut self, message: RoomMessage, events: &mut Vec<ClientEvent>) -> Result<(), AdapterError> {
        match message {
            RoomMessage::Joined { version, epoch, base, tail, presence } => {
                let base = base64::engine::general_purpose::STANDARD
                    .decode(base)
                    .map_err(|error| AdapterError::Invalid(format!("the join's base is not base64: {error}")))?;
                let tail = tail
                    .into_iter()
                    .map(|record| {
                        let change = PdfChange::from_value(&record.change)?;
                        Ok(JoinedChange { version: record.version, actor: record.actor, ms: record.ms, change })
                    })
                    .collect::<Result<Vec<_>, AdapterError>>()?;
                let presence = presence.into_iter().map(PresenceValue::from_record).collect();
                self.joined = true;
                self.version = version;
                events.push(ClientEvent::Joined { version, epoch, base, tail, presence });
            }
            RoomMessage::Accepted { version, published } => {
                self.version = version;
                events.push(ClientEvent::Accepted { version, published });
            }
            RoomMessage::Applied { version, change } => {
                self.version = version;
                events.push(ClientEvent::Applied { version, change: Box::new(PdfChange::from_value(&change)?) });
            }
            RoomMessage::Published { answer } => events.push(ClientEvent::Published(answer)),
            RoomMessage::Resolved => events.push(ClientEvent::Resolved),
            RoomMessage::Refused { kind, message } => events.push(ClientEvent::Refused { kind, message }),
            RoomMessage::Presence { peer, name, access, kind, payload } => {
                events.push(ClientEvent::Presence(PresenceValue::from_record(PresenceRecord { peer, name, access, kind, payload })));
            }
            RoomMessage::Left { peer } => events.push(ClientEvent::Left { peer }),
        }
        Ok(())
    }
}
