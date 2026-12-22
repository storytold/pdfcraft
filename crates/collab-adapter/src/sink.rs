//! The cabinet's commit when the transport answers later (increment 1.34): the page's `fetch`.
//!
//! [`Cabinet::commit`](crate::commit::Cabinet) is synchronous — a desktop socket answers inside
//! the call — but a browser's `fetch` cannot: it resolves on a later microtask, after the frame
//! that started it. [`CommitSink`] is the shell's half of that: it takes one request (the page
//! starts its `fetch`), and hands the answers back on a later poll. [`SinkCabinet`] is the room's
//! half: it is a [`Cabinet`] that starts the request and answers
//! [`CabinetError::InFlight`] until the shell has the cabinet's answer, then returns that answer
//! (matched by the idempotency key) exactly as [`HttpCabinet`](crate::http::HttpCabinet) would.
//!
//! Nothing about the contract moves: the request is the same `{fileId, bytes, sha256, version,
//! expectedVersion}` callback, a `200`/`201` is `committed {version, etag}`, a `409` is
//! [`CabinetError::Stale`] with both sides, and a `403` is [`CabinetError::Forbidden`]. Only the
//! *timing* is the shell's: the link's version and etag advance on the answer, never on the start,
//! so a `409` leaves them where they were and a lost answer is the same idempotency key again.

use std::collections::VecDeque;

use crate::commit::{Cabinet, CabinetError, CommitRequest, Committed};

/// One request the shell started and the answer it brought back.
#[derive(Debug)]
pub struct Resolved {
    /// The request the shell was handed, so the room can match the answer to the commit it made.
    pub request: CommitRequest,
    /// `committed {version, etag}`, the `409`, the `403` or an unavailable cabinet.
    pub answer: Result<Committed, CabinetError>,
}

/// The transport's later answer: a browser's `fetch`, or a test's scripted response.
///
/// A shell sends one request at a time (the room's publication queue never has two in flight),
/// and takes every answer that arrived since its last call, oldest first. A shell that never
/// answers leaves the room's base queued, which is the publication queue's retry.
pub trait CommitSink {
    /// Take one request and start its transport. The answer comes back through
    /// [`take`](Self::take) later; the sink owns the request until then.
    fn send(&mut self, request: CommitRequest);

    /// The answers that arrived since the last call, oldest first.
    fn take(&mut self) -> Vec<Resolved>;
}

/// A [`Cabinet`] over a [`CommitSink`]: the room's synchronous commit hands the request to the
/// shell and gets its answer on a later attempt, matched by `fileId:version:sha256`.
///
/// The first commit of a base answers `InFlight` (mapped to
/// [`AdapterError::Pending`](crate::apply::AdapterError::Pending) by
/// [`CabinetLink`](crate::commit::CabinetLink)); the base stays queued and the next retry finds
/// the answer. A different request started while one is in flight is also `InFlight`: the shell
/// carries one commit at a time, and starting a second would let a newer base overtake the one
/// whose answer was lost.
pub struct SinkCabinet<S> {
    sink: S,
    /// The request the shell has not answered yet.
    in_flight: Option<CommitRequest>,
    /// Answers drained from the sink and not returned yet.
    answers: VecDeque<Resolved>,
}

impl<S> SinkCabinet<S> {
    /// A cabinet over a shell's sink.
    pub fn new(sink: S) -> Self {
        Self { sink, in_flight: None, answers: VecDeque::new() }
    }

    /// The request the shell has not answered yet, for a shell that reads the state it shares
    /// with its sink rather than the sink itself.
    pub fn in_flight(&self) -> Option<&CommitRequest> {
        self.in_flight.as_ref()
    }

    /// The sink, for a shell that keeps the far end.
    pub fn sink(&self) -> &S {
        &self.sink
    }
}

impl<S: CommitSink> SinkCabinet<S> {
    /// Move every answer the shell produced into the local queue.
    fn collect(&mut self) {
        self.answers.extend(self.sink.take());
    }

    /// Take the answer to `request`, when the shell already produced it.
    fn resolved(&mut self, request: &CommitRequest) -> Option<Result<Committed, CabinetError>> {
        let key = request.idempotency_key();
        let position = self.answers.iter().position(|resolved| resolved.request.idempotency_key() == key)?;
        self.answers.remove(position).map(|resolved| resolved.answer)
    }
}

impl<S: CommitSink> Cabinet for SinkCabinet<S> {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
        self.collect();
        if let Some(answer) = self.resolved(request) {
            // The request this answer belongs to is no longer in flight: the shell finished it.
            if self.in_flight.as_ref().is_some_and(|flying| flying.idempotency_key() == request.idempotency_key()) {
                self.in_flight = None;
            }
            return answer;
        }
        if self.in_flight.as_ref().is_some_and(|flying| flying.idempotency_key() == request.idempotency_key()) {
            // The shell has it and has not answered: not a failure, ask again later.
            return Err(CabinetError::InFlight);
        }
        if self.in_flight.is_some() {
            // One commit at a time: a second start would let a newer base overtake the one whose
            // answer was lost, and the queue must not reorder versions.
            return Err(CabinetError::InFlight);
        }
        self.sink.send(request.clone());
        self.in_flight = Some(request.clone());
        Err(CabinetError::InFlight)
    }
}

impl<S: std::fmt::Debug> std::fmt::Debug for SinkCabinet<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SinkCabinet")
            .field("sink", &self.sink)
            .field("in_flight", &self.in_flight)
            .field("answers", &self.answers.len())
            .finish()
    }
}
