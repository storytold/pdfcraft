//! The PDF document model as the RFC-0020 collaboration contracts will call it.
//!
//! This is increment 1 of the adapter (`docs/collab/adapters.md`): the half of the adapter the
//! contract will call, and which the closed `feature/realtime-collaboration` branch already
//! proves. It names no trait, because the live-session contracts PR does not exist yet and a local
//! `DocSchema`-shaped trait would be another protocol copy (RFC-0040 rule 16). It carries no
//! envelope, no operation ids and no ordering: those belong to the room, and increment 2 is
//! `impl DocSchema`/`impl HubAdapter` over this module when the contract lands.
//!
//! Four pieces, each a module:
//!
//! - [`schema`] — `PdfSchema`: the node kinds, which kind may hold which, and the property bounds
//!   the protocol and the 160 KiB page channel impose.
//! - [`view`] — `PdfView`: a document's merge-class projection (pages, comments, form fields, the
//!   outline) as a replica sees it.
//! - [`change`] — `PdfChange`: the merge-class mapping both ways, with the wire names the branch
//!   asserts stable, plus the structural page, template and replace changes the ported cases need.
//!   A page copy travels whole (base64 in the body), so every replica inserts the same page.
//!   Increment 1.17 adds text boxes, a fill and border style, template spawn/show/hide and
//!   Replace Pages, and [`PdfChange::check`](change::PdfChange::check) is their one bounds gate.
//! - [`apply`] — `PdfAdapter`: `apply` glue through `Session::apply`. A comment is addressed by
//!   `/NM` (ADR-0002), so the named engine edits (`AddAnnotationNamed`, `ReplyToAnnotationNamed`,
//!   `SetAnnotationStatusNamed`) write the name the room accepted on every replica.
//! - [`text`] — the contract's `Texts` path for the two whole-string properties: an edit becomes
//!   per-character operations, and the mirror that names characters is the app's (increment 1.11).
//! - [`presence`] — the live room the interface draws: two app-chosen presence kinds, and the
//!   snapshot a `PdfSession` folds into `Room { me, peers }` (increment 1.9).
//! - [`transport`] — the app-side driver: `RoomPump` announces the page the reader turns to and
//!   reads the room on a fixed cadence, feeding the presence pane from a joined session.
//! - [`commit`] — the cabinet's commit: the callback body `{fileId, bytes, sha256, version,
//!   expectedVersion}`, the `committed {version, etag}` answer, a stale etag as `409`, the
//!   [`CabinetLink`](commit::CabinetLink) that keeps the etag the cabinet has (increment 1.12),
//!   and [`SessionSave`](commit::SessionSave), the Save the app calls: the commit lock and the
//!   publication queue, with `from_copy` for a restart that read `CABINET` (increment 1.13).
//! - [`replica`] — the app's edit path through the room: a window `Edit` becomes a change the
//!   session submits, the session's replica applies it, and the window applies the edit the room
//!   accepted; a remote entry comes back as the edit that shows it (increment 1.15). The room's
//!   per-user Undo and Redo are new operations, never snapshots (increments 1.16 and 1.17).
//! - [`store`] — the daemon's durable room state: `CURRENT`, the versioned base, `journal.jsonl`
//!   and `CABINET`, replayed on open (increment 1.20). The same state can live in memory and
//!   travel as one snapshot the page's shell stores in its browser (increment 1.35).
//! - [`control`] — the daemon's commit lock and publication queue: a base is written and queued
//!   under the lock, published after it, retried with the same key and rebuilt from `CURRENT` vs
//!   `CABINET` on a restart (increment 1.20).
//! - [`room`] — the daemon's room loop over that control plane: a transport's messages in, the
//!   replica applied and journaled before the acknowledgement, the forced-commit policy and the
//!   publication out (increment 1.21). The seam is [`RoomLink`](room::RoomLink), so a socket, a
//!   host bridge and a test drive the same loop.
//! - [`host`] — the two hosts that implement that seam (increment 1.22): a desktop loopback
//!   socket ([`SocketHost`](host::SocketHost)) and the browser's page bridge
//!   ([`BridgeHost`](host::BridgeHost)), both behind one [`HostTransport`](host::HostTransport);
//!   [`HostLink`](host::HostLink) answers the peer that wrote and broadcasts an accepted change to
//!   the others, and [`HostDriver`](host::HostDriver) serves and ticks on the host's clock.
//! - [`http`] — the cabinet's commit endpoint over plain HTTP as a [`Cabinet`] (increment 1.23), so
//!   a shell attaches [`HostDriver`](host::HostDriver) to a real publication target instead of a
//!   test double; TLS and the page's `fetch` stay `craft-cloud`'s half.
//! - [`hosted`] — the desktop shell's own room (increment 1.24): [`HostConfig`](hosted::HostConfig)
//!   reads the environment, and [`HostedRoom`](hosted::HostedRoom) opens one document's room over
//!   a real [`SocketHost`](host::SocketHost) with [`HttpCabinet`](http::HttpCabinet) publishing
//!   its commits, so the app's `room_tick` serves participants and the cabinet from one object.
//! - [`bridge`] — the browser shell's own room (increment 1.28): [`BridgeRoom`](bridge::BridgeRoom)
//!   opens one document's room over the page bridge and implements the same [`HostedLoop`] the
//!   desktop room does, so a page's worker drives it with [`InlineRoom`](worker::InlineRoom).
//! - [`client`] — the page as a *client* of a hosted room (increment 1.31): [`RoomClient`] joins
//!   with the cabinet's ticket, submits and commits over one frame at a time, and turns the
//!   daemon's `Joined`/`Accepted`/`Applied`/`Published`/`Refused`/close frames into typed events.
//!   The socket is the shell's [`ClientTransport`] (a `web-sys` `WebSocket` in the browser, a
//!   `tungstenite` one in the headless test); the daemon stays the authority on the role.
//! - [`page_client`] — the page window over that client (increment 1.32):
//!   [`ClientRoom`](page_client::ClientRoom) holds the window's copy of the room's document, folds
//!   the join's base and tail and every `Applied` change into it as the window edit that shows it,
//!   records the publication answers a Save waits for, and reports a closed socket with its
//!   reason. It is a [`Replica`](replica::Replica), so a viewer is gated before the wire and Undo
//!   and Redo are new operations.
//!
//! Two properties are the whole `Texts` surface here (adapters.md §3): a comment body
//! (`annotation.set_contents`) and a form-field value (`field.set_value`). Both are edited through
//! `Texts` as per-character operations, so concurrent edits merge instead of one overwriting the
//! other; the `Texts`-free whole-string change remains only as the resolved write a replica makes.
//! Page text is not in a session on purpose. An edit the projection cannot represent is refused
//! at command entry, before the document changes.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod apply;
pub mod bridge;
pub mod change;
pub mod client;
pub mod commit;
pub mod control;
pub mod durable;
pub mod host;
#[cfg(not(target_arch = "wasm32"))]
pub mod hosted;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
pub mod hub;
pub mod lease;
pub mod page_client;
pub mod presence;
pub mod relay;
pub mod replica;
pub mod room;
pub mod schema;
pub mod sink;
pub mod store;
pub mod text;
pub mod transport;
pub mod view;
pub mod worker;
pub mod worker_replica;

pub use apply::{Access, AdapterError, Applied, PdfAdapter};
pub use bridge::{BridgeRoom, PageReplica, SnapshotSink};
pub use change::{ChangeClass, Mark, PdfChange, StyleOverride};
pub use client::{ClientEvent, ClientTransport, JoinedChange, LinkStatus, PresenceValue, RoomClient};
pub use commit::{Cabinet, CabinetError, CabinetLink, CommitRequest, Committed, RoomBase, SaveAnswer, SessionSave, sha256};
pub use control::{Control, Pending};
pub use durable::{COMPACT_EVERY, Persist, RoomPersistence};
#[cfg(not(target_arch = "wasm32"))]
pub use host::SocketHost;
pub use host::{
    AccessWire, BridgeHost, BridgePeer, HostDriver, HostFrame, HostLink, HostTransport, MAX_FRAME_BYTES, PeerId, PeerMessage, PresenceRecord,
    Publication, RoomMessage, Served, TailChange,
};
#[cfg(not(target_arch = "wasm32"))]
pub use hosted::{HostConfig, HostedReplica, HostedRoom};
#[cfg(not(target_arch = "wasm32"))]
pub use http::HttpCabinet;
pub use hub::{DocSchema, HubAdapter, MERGE_KIND, PAGE_TREE_SCOPE, PdfSession, TextEdit};
pub use lease::{LEASE_MS, Lease, Opening};
pub use page_client::{ClientLink, ClientRoom};
pub use presence::{CARET_KIND, PAGE_KIND, PageCaret, PageSelection, Room, RoomPeer};
pub use relay::{JournalFollow, RelayBeat, RelayFeed, journal_change};
pub use replica::{PdfReplica, Replica, Submitted};
pub use room::{
    Accepted, CommitPolicy, DEFAULT_COMMIT_BYTES, DEFAULT_COMMIT_IDLE_MS, DEFAULT_COMMIT_OPS, Inbound, JoinAnswer, Outbound, RoomLink, RoomLoop, Seed,
};
pub use schema::{Bound, Kind, PdfSchema, Property, Unit};
pub use sink::{CommitSink, Resolved, SinkCabinet};
pub use store::{CABINET, CURRENT, CabinetCopy, JOURNAL, JournalRecord, Replay, Replayed, Store};
pub use text::{TEXT_KIND, TextBody, TextTarget};
pub use transport::{ROOM_INTERVAL, RoomFeed, RoomPump, Step};
pub use view::{AnnotationNode, FieldNode, OutlineNode, PageNode, PdfView};
pub use worker::{HostedLoop, InlineRoom, PUBLICATION_RETRY_MS, RoomStatus, RoomUpdate, RoomWorker};
pub use worker_replica::WorkerReplica;

#[cfg(test)]
mod tests;
