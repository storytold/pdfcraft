//! The browser store's write lease: which tab may write a page room (increments 1.36 and 1.40).
//!
//! A `?page-room=` is one room several tabs on one origin may open. Exactly one of them writes the
//! room's durable store — the snapshot and the journal lines after it — and the others read it. The
//! claim is a record in the store's `meta` object store, `<token>:<milliseconds>`: the tab that
//! wrote it most recently owns the room until [`LEASE_MS`] passes with no further write.
//!
//! Increment 1.36 claimed the lease once, when a tab opened, and a tab that lost it stayed a reader
//! for as long as it was open. Increment 1.40 makes the record a heartbeat both halves keep asking
//! about: an owner touches it while its tab lives, a reader checks it while waiting, and the tab's
//! token survives a reload (the browser shell keeps it in the tab's session storage). That answers
//! the two questions the shell has:
//!
//! - **Is the room free for me?** [`Lease::free`] — no record, a record older than the lease, or
//!   this tab's own record. A reloaded owner finds its own record and keeps the room instead of
//!   becoming a reader for one lease period; a reader that finds the writer's tab gone takes the
//!   room; an owner whose record a second tab took over finds a live foreign record and steps down.
//! - **What do I write?** [`Lease::record`] — the token and the millisecond the write happened,
//!   which is what the next tab reads back.
//!
//! Nothing here reads IndexedDB or a clock: the shell reads the record in the same transaction that
//! decides the write and passes its own milliseconds, so a headless test drives the same policy a
//! browser does. The browser's store only reads and conditionally writes the string.
//!
//! A record this build cannot read — a different format, a hand-edited value — is not a live claim:
//! [`Lease::free`] lets the tab take the room, because refusing would leave the room writerless for
//! every tab after the one that wrote it.
//!
//! A duplicated tab copies its session storage and therefore its token, so the record alone cannot
//! tell it from a reload of the owner — both see the record as `mine`. Increment 1.43 adds
//! [`Lease::opening`]: the shell asks the room's channel whether another live page answers to the
//! token; a live twin means this page is a duplicate, which takes a fresh token
//! ([`Lease::renew`]) and is refused the held room, while a reload with no twin keeps its token.

/// How long a writer's lease holds after its last write. A tab that went away stops touching the
/// record, and a tab that is still open touches it every few seconds; the difference is the room's
/// owner.
///
/// The lease outlasts a hidden tab's timer: a browser coalesces a background page's timers to
/// roughly one a minute, so a shorter lease would move the room away from an owner whose tab is
/// still open — the owner would come back as a reader and the two tabs would trade the room on
/// every switch. Ninety seconds is a minute and a half of silence: longer than a hidden tab's
/// heartbeat, shorter than a person's patience for the room to pass to the tab they are looking at.
pub const LEASE_MS: f64 = 90_000.0;

/// What opening the room finds about this tab's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// This tab's token is its own: a first visit, or a reload with no other live page holding it.
    Keep,
    /// Another live page answered with the same token: a duplicated tab copied the session
    /// storage. It must rotate to a fresh token instead of sharing the owner's lease.
    Rotate,
}

/// One tab's claim on a room's store: the token every record it writes carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    token: String,
}

impl Lease {
    /// This tab's lease. The token is the tab's identity — random for a first visit and kept in the
    /// tab's session storage afterwards, so a reload of the owner is still the owner.
    pub fn new(token: impl Into<String>) -> Self {
        Self { token: token.into() }
    }

    /// The token every record this lease writes starts with.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The lease with a fresh token, after a duplicated tab was told apart from a reload
    /// (increment 1.43). A fresh token is foreign to the owner's live record, so [`free`](Self::free)
    /// refuses this tab the room until the owner's lease runs out.
    pub fn renew(&self, token: impl Into<String>) -> Self {
        Self::new(token)
    }

    /// What a token that came back from the tab's session storage means (increment 1.43):
    /// `twin_live` is whether another live page answered a probe for the same token on the room's
    /// channel. A live twin makes this page a duplicated tab — rotating the token is the only way
    /// two tabs do not both read the owner's record as `mine` — while no answer is a reload.
    pub fn opening(&self, twin_live: bool) -> Opening {
        if twin_live { Opening::Rotate } else { Opening::Keep }
    }

    /// The record to persist at `now`: the token, a colon, then the millisecond.
    pub fn record(&self, now: f64) -> String {
        format!("{}:{now:.0}", self.token)
    }

    /// The milliseconds a stored record names, when it is one this build wrote.
    pub fn time(record: &str) -> Option<f64> {
        record.rsplit_once(':').and_then(|(_, time)| time.parse().ok())
    }

    /// Whether this tab wrote `record`. A reload keeps the token, so the owner meets its own record.
    pub fn mine(&self, record: &str) -> bool {
        record.strip_prefix(&self.token).is_some_and(|rest| rest.starts_with(':'))
    }

    /// Whether this tab may write the room at `now`: no record yet, this tab's own record, or a
    /// record older than [`LEASE_MS`] — the tab that wrote it is gone. A record that is not one this
    /// build wrote is taken too; see the module note.
    pub fn free(&self, held: Option<&str>, now: f64) -> bool {
        match held {
            None => true,
            Some(record) => self.mine(record) || Self::time(record).is_none_or(|at| now - at > LEASE_MS),
        }
    }

    /// The record to write when the room is free, and `None` when another live tab holds it. The
    /// shell writes the answer inside the transaction that read `held`, so no second tab can slip
    /// between the two.
    pub fn claim(&self, held: Option<&str>, now: f64) -> Option<String> {
        self.free(held, now).then(|| self.record(now))
    }
}
