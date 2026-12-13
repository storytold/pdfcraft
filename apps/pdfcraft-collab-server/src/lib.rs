//! The PdfCraft collaboration daemon: a thin server over the adapter's own room loop.
//!
//! The adapter (`crates/collab-adapter`) already owns the document model, the change projection,
//! the durable store (`CURRENT`, `versions/<N>/file.pdf`, `journal.jsonl`, `CABINET`), the commit
//! lock, the publication queue and [`RoomLoop`](pdfcraft_collab_adapter::RoomLoop). What it does
//! not own is a listener: the desktop shell drives its own loopback socket and the browser a page
//! bridge. This crate is the missing server shell — WebSocket (optionally TLS) transport, the
//! cabinet's JWT ticket, the health/metrics probe, the control plane that creates rooms, and the
//! limits a public listener needs. It adds no room logic of its own.
//!
//! The modules:
//!
//! - [`auth`] — verifies the cabinet's HS256 or RS256 session ticket; the ticket's `sub`, file and
//!   role are the only identity a connection has.
//! - [`ws`] — the accept loop and one thread per peer. A verified ticket binds the connection to
//!   one room; a `submit` frame's `actor` and `access` are overwritten from the ticket, and
//!   `commit`/`publish`/`resolve` are refused for a role that may not edit. Frames are the
//!   adapter's [`HostFrame`](pdfcraft_collab_adapter::HostFrame) JSON, so the same bytes serve a
//!   socket, a page and this daemon.
//! - [`daemon`] — one `RoomLoop` per file over a `HostDriver`, the room registry and the counters
//!   `/health` and `/metrics` read. `--documents` seeds rooms for development; the control plane
//!   creates them in production.
//! - [`http`] — the bounded one-request HTTP reader/writer both endpoints share.
//! - [`service`] — the health/metrics listener and the cabinet's `POST /v1/sessions` control plane
//!   (create, resolve a `409`, revoke a session).
//!
//! The local dev cabinet ([`local`]) keeps the cabinet's version/etag in memory when no
//! `--callback-url` is configured, so a commit still advances the store. The daemon never logs a
//! token, a comment body or a PDF byte.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod auth;
pub mod daemon;
pub mod http;
mod local;
pub mod service;
pub mod ws;
