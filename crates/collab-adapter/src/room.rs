//! The daemon's room loop: one authoritative document, the control plane behind it, and the
//! transport seam a socket or a host bridge sits behind.
//!
//! Increment 1.20 put the daemon's state and publication in [`crate::Store`] and
//! [`crate::Control`], but nothing drove them: the old daemon on `feature/realtime-collaboration`
//! still owned the loop. This module is that loop as an adapter object, so the app that hosts a
//! room — a WebSocket server, the browser's host bridge, or a test — supplies only a
//! [`RoomLink`] and the clock.
//!
//! The loop keeps one order, and it is the order the old daemon proved:
//!
//! 1. A submission is checked against the role first and the projection's bounds second, then
//!    applied to the authoritative replica; only a change the document took is journaled. An
//!    apply that fails refuses nothing that was written (the engine resolves before it writes).
//! 2. The journal record is synced before the change is acknowledged. A record that cannot be
//!    written poisons the room: the change is in memory but not durable, so later submissions are
//!    refused rather than acknowledged on top of an untracked document.
//! 3. A commit takes the commit lock ([`Control::commit`]): the replica's own bytes become the
//!    base, the journal entries it contains are dropped and the base is queued. The publication
//!    runs after that call returns ([`Control::publish`]), so a slow or absent cabinet never
//!    holds the room.
//! 4. The forced-commit policy is size and idle, both time-free: a submission carries its
//!    acceptance time, and the transport calls [`RoomLoop::tick`] with its own clock. `0` disables
//!    a threshold, as in `RoomConfig` on the old daemon.
//!
//! A restart is [`RoomLoop::open`] with no seed: the base and the journal tail rebuild the
//! replica, and [`Control::open`] rebuilds the publication queue from `CURRENT` vs `CABINET`, so
//! [`RoomLoop::resume`] republishes the base whose answer was lost with the same idempotency key.
//! A seed — a file the cabinet already holds — writes the base at version 0 with the cabinet's
//! etag, so the first commit replaces that copy and the seed itself is never published.

use std::path::PathBuf;

use crate::apply::{Access, AdapterError, Applied, PdfAdapter};
use crate::change::PdfChange;
use crate::commit::{Cabinet, SaveAnswer, sha256};
use crate::control::Control;
use crate::store::{CabinetCopy, Replayed, Store};

/// The journal size that forces a commit: accepted changes since the base.
pub const DEFAULT_COMMIT_OPS: usize = 2000;
/// The journal size that forces a commit: bytes of the accepted change bodies since the base.
pub const DEFAULT_COMMIT_BYTES: usize = 8 * 1024 * 1024;
/// The idle time that forces a commit after the newest accepted change.
pub const DEFAULT_COMMIT_IDLE_MS: u64 = 300_000;

/// When the room commits without being asked. Both size thresholds count the journal since the
/// committed base; the idle one counts from the newest accepted change. A zero threshold is off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitPolicy {
    pub ops: usize,
    pub bytes: usize,
    pub idle_ms: u64,
}

impl Default for CommitPolicy {
    fn default() -> Self {
        Self { ops: DEFAULT_COMMIT_OPS, bytes: DEFAULT_COMMIT_BYTES, idle_ms: DEFAULT_COMMIT_IDLE_MS }
    }
}

/// The document a room starts from: a file the cabinet already holds. Its tag is the cabinet's own
/// opaque value; a source with no cabinet copy names none, and the room's first commit has no
/// `expectedVersion`.
#[derive(Clone, Debug)]
pub struct Seed {
    pub bytes: Vec<u8>,
    pub etag: Option<String>,
    /// The cabinet's numbering of that copy, when the caller names it: the first publication sends
    /// it as `expectedVersion` while the room's own version starts at 0.
    pub cabinet_version: Option<u64>,
}

/// One message a transport hands the loop. A transport authenticates and authorizes its client
/// before it builds one; the join carries no identity because the answer is the same for every
/// participant, and every submission carries the role the session was admitted with.
#[derive(Clone, Debug)]
pub enum Inbound {
    /// A participant joined: send the committed base and the journal tail after it.
    Join,
    /// One accepted-by-the-client change, with the room's clock for its acceptance. A change is
    /// boxed so a transport's queue stays one pointer per message.
    Submit { actor: String, access: Access, change: Box<PdfChange>, ms: u64 },
    /// Commit now, whether or not the policy is due.
    Commit,
    /// Publish what the queue holds (a retry after a reconnect), without a new commit.
    Publish,
    /// An operator's resolution of a conflict: the cabinet's current etag and numbering.
    Resolve { etag: String, version: u64 },
}

/// What a joining participant applies before it submits: the committed base and the journal tail
/// after it, with the room's last accepted version and the base's epoch.
#[derive(Debug)]
pub struct JoinAnswer {
    pub version: u64,
    pub epoch: u64,
    pub base: Vec<u8>,
    pub tail: Vec<Replayed>,
}

/// What the loop answers. The publication is part of the acknowledgement of a submission, because
/// a forced commit is caused by it; a transport that does not care ignores `None`.
#[derive(Debug)]
pub enum Outbound {
    Joined(JoinAnswer),
    Accepted { version: u64, published: Option<SaveAnswer>, change: Box<PdfChange> },
    Published(SaveAnswer),
    Resolved,
    Refused(AdapterError),
}

/// The transport seam: a WebSocket server, a host bridge or a test script. `next` returns `None`
/// when the link has nothing more to read now; `serve` drains exactly that much and returns.
pub trait RoomLink {
    fn next(&mut self) -> Result<Option<Inbound>, AdapterError>;

    fn send(&mut self, outbound: Outbound) -> Result<(), AdapterError>;
}

/// One accepted change and, when the policy was due, what committing it answered.
#[derive(Debug)]
pub struct Accepted {
    pub version: u64,
    pub published: Option<SaveAnswer>,
    /// The change as the room journaled it: a restore that named a session-local copy token is
    /// this room's body-bearing form, which is what every other replica must receive.
    pub change: PdfChange,
}

/// A room as its daemon owns it: the authoritative replica, the control plane and the next
/// version. Not `Sync`: the transport serialises calls into it, as the old daemon's hub did.
pub struct RoomLoop<C> {
    room: PdfAdapter,
    control: Control<C>,
    /// The last accepted version: the base's version plus every journal record after it.
    version: u64,
    epoch: u64,
    policy: CommitPolicy,
    since_ops: usize,
    since_bytes: usize,
    newest_ms: u64,
    poisoned: Option<String>,
}

/// The form of a change the room keeps: a restore a client named by a session-local copy token
/// becomes the body or page bytes the apply resolved, so replay and every other replica are
/// self-contained.
fn durable_change(change: PdfChange, applied: &Applied) -> PdfChange {
    if let PdfChange::RestoreAnnotation { body: None, .. } = &change
        && applied.body.is_some()
    {
        return PdfChange::RestoreAnnotation { copy: None, body: applied.body.clone() };
    }
    if let PdfChange::RestorePage { at, page_copy: None, .. } = &change
        && applied.page_copy.is_some()
    {
        return PdfChange::RestorePage { at: *at, copy: None, page_copy: applied.page_copy.clone() };
    }
    change
}

impl<C: Cabinet> RoomLoop<C> {
    /// Open a room directory. With a committed base the replica is the base plus the journal tail;
    /// without one, `seed` is the document the room starts from (a room with neither is refused).
    /// A base ahead of `CABINET` — a commit whose publication a restart interrupted — is queued by
    /// the control plane here; [`resume`](Self::resume) publishes it.
    pub fn open(cabinet: C, file: impl Into<String>, dir: impl Into<PathBuf>, seed: Option<Seed>) -> Result<Self, AdapterError> {
        Self::open_with(cabinet, file, Store::open(dir)?, seed)
    }

    /// Open a room over a store the caller already holds: a directory (what [`open`](Self::open)
    /// does), or a page's in-memory state rebuilt from its snapshot (increment 1.35). With a
    /// committed base the replica is the base plus the journal tail; without one, `seed` is the
    /// document the room starts from (a room with neither is refused).
    pub fn open_with(cabinet: C, file: impl Into<String>, mut store: Store, seed: Option<Seed>) -> Result<Self, AdapterError> {
        let file = file.into();
        if store.base()?.is_none() {
            let seed = seed.ok_or_else(|| AdapterError::Invalid("the room has no committed base and no seed".to_owned()))?;
            // Open before writing: a file the engine refuses must not leave a base and a marker
            // behind, or the corrected file would meet the old tag as a conflict nobody can clear.
            PdfAdapter::open(&file, seed.bytes.clone())?;
            // The marker goes first, the base last: a failure between the two leaves no base, so
            // the retry takes the seed branch again and writes the marker with the supplied etag.
            // The other order would leave a version-zero base whose etag a retry silently lost.
            if let Some(etag) = seed.etag {
                let copy = CabinetCopy { version: 0, etag, expected: seed.cabinet_version, sha256: Some(sha256(&seed.bytes)) };
                store.set_cabinet(Some(copy))?;
            }
            store.write_base(0, 0, &seed.bytes)?;
        }
        let control = Control::open(cabinet, file.clone(), store)?;
        let replay = control.replay()?;
        let base = replay.base.clone().ok_or_else(|| AdapterError::Invalid("the room's committed base cannot be read".to_owned()))?;
        let mut room = PdfAdapter::open(&file, base)?;
        let mut version = replay.version;
        let mut since_bytes = 0;
        for record in &replay.records {
            room.apply(record.change.clone())?;
            version = version.max(record.version);
            since_bytes += serde_json::to_vec(&record.change.to_value()).map_or(0, |body| body.len());
        }
        // The tail is work the cabinet has not seen: restoring the counters keeps it eligible for
        // the size and idle thresholds and for an explicit `Commit` after a restart. The idle
        // clock starts at the restart because the transport's own clock restarts there too.
        let since_ops = replay.records.len();
        Ok(Self {
            room,
            control,
            version,
            epoch: replay.epoch,
            policy: CommitPolicy::default(),
            since_ops,
            since_bytes,
            newest_ms: 0,
            poisoned: None,
        })
    }

    /// Reopen this room on another store (increment 1.43): a reader tab that fell behind a
    /// compaction adopts the store's snapshot plus tail as its new base without reopening the page.
    /// The room's document, version and epoch become the store's; the cabinet link and the file stay.
    pub fn rebase(&mut self, store: Store) -> Result<(), AdapterError> {
        let file = self.control.file().to_owned();
        let replay = store.replay()?;
        let base = replay.base.ok_or_else(|| AdapterError::Invalid("the room's new base cannot be read".to_owned()))?;
        let mut room = PdfAdapter::open(&file, base)?;
        let mut version = replay.version;
        let mut since_bytes = 0;
        for record in &replay.records {
            room.apply(record.change.clone())?;
            version = version.max(record.version);
            since_bytes += serde_json::to_vec(&record.change.to_value()).map_or(0, |body| body.len());
        }
        self.control.rebase(store);
        self.room = room;
        self.version = version;
        self.epoch = replay.epoch;
        self.since_ops = replay.records.len();
        self.since_bytes = since_bytes;
        self.newest_ms = 0;
        self.poisoned = None;
        Ok(())
    }

    /// The forced-commit policy the transport chose.
    pub fn set_policy(&mut self, policy: CommitPolicy) {
        self.policy = policy;
    }

    /// The last accepted version.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The epoch of the committed base.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The authoritative replica, for metrics and tests.
    pub fn room(&self) -> &PdfAdapter {
        &self.room
    }

    /// The control plane behind the loop.
    pub fn control(&self) -> &Control<C> {
        &self.control
    }

    /// The store the room journals into: a page's shell snapshots it to persist the room.
    pub fn store(&self) -> &Store {
        self.control.store()
    }

    /// The last refused publication, as the interface shows it.
    pub fn conflict(&self) -> Option<&str> {
        self.control.conflict()
    }

    /// Whether a base waits for the cabinet.
    pub fn pending(&self) -> bool {
        self.control.pending()
    }

    /// Why the room stopped accepting changes, when it did (a journal write that failed after the
    /// change was applied).
    pub fn poisoned(&self) -> Option<&str> {
        self.poisoned.as_deref()
    }

    /// Accept one change: role, bounds, the document, then the journal — the order that never
    /// acknowledges a change the room could not replay. A change that fails before the journal is
    /// a plain refusal (the document is unchanged); a journal failure poisons the room.
    pub fn submit(&mut self, actor: &str, access: Access, change: PdfChange, ms: u64) -> Result<Accepted, AdapterError> {
        if let Some(reason) = &self.poisoned {
            return Err(AdapterError::Invalid(format!("the room stopped accepting changes: {reason}")));
        }
        if !access.may_change(&change) {
            return Err(AdapterError::Forbidden);
        }
        change.check()?;
        let applied = self.room.apply(change.clone())?;
        // A restore the client named by a copy token only that client holds is journaled and
        // broadcast with the body or page bytes the apply resolved, so a restart or a late joiner
        // does not need a cache it never had.
        let durable = durable_change(change, &applied);
        let version = self.version + 1;
        if let Err(error) = self.control.record(version, actor, &durable, ms) {
            // The change is in the replica but not on disk: a restart would lose an acknowledged
            // edit, so nothing more is acknowledged until an operator reopens the room.
            self.poisoned = Some(error.to_string());
            return Err(error);
        }
        self.version = version;
        self.since_ops += 1;
        self.since_bytes += serde_json::to_vec(&durable.to_value()).map_or(0, |body| body.len());
        self.newest_ms = ms;
        let published = if self.due(ms) { Some(self.commit_now()) } else { None };
        Ok(Accepted { version, published, change: durable })
    }

    /// The committed base and the journal tail after it: what a joining participant applies before
    /// it submits. Read from the store, so a reconnect sees exactly what a restart would replay.
    pub fn join(&self) -> Result<JoinAnswer, AdapterError> {
        let replay = self.control.replay()?;
        let base = replay.base.ok_or_else(|| AdapterError::Invalid("the room's committed base cannot be read".to_owned()))?;
        Ok(JoinAnswer { version: self.version, epoch: replay.epoch, base, tail: replay.records })
    }

    /// The commit lock: write the replica as the base at the last accepted version, drop the
    /// journal entries the base contains, queue it, then publish after the lock. A room with
    /// nothing past its base only retries the queue, so the commit version always advances.
    pub fn commit_now(&mut self) -> SaveAnswer {
        if let Some(reason) = &self.poisoned {
            // The replica holds an edit the journal refused; a base built from it would publish
            // that edit under a version the room never acknowledged. The operator reopens the
            // room, which replays the last accepted state from the journal.
            return SaveAnswer::Refused(AdapterError::Invalid(format!("the room stopped accepting changes: {reason}")));
        }
        if self.since_ops == 0 {
            return self.control.retry();
        }
        let bytes = match self.room.save() {
            Ok(bytes) => bytes,
            Err(error) => return SaveAnswer::Refused(error),
        };
        if let Err(error) = self.control.commit(self.version, self.epoch, bytes) {
            return SaveAnswer::Refused(error);
        }
        // The base now contains the journal, whatever the publication answers: the next edit is
        // the version after it, and a queued base is the queue's job, not the journal's.
        self.since_ops = 0;
        self.since_bytes = 0;
        self.newest_ms = 0;
        self.control.publish()
    }

    /// Publish what the queue holds, without a new commit.
    pub fn publish(&mut self) -> SaveAnswer {
        self.control.retry()
    }

    /// Publish a base a restart queued (or retry a lost answer). `Idle` when the room is clean.
    pub fn resume(&mut self) -> SaveAnswer {
        self.control.retry()
    }

    /// An operator's resolution names the copy the cabinet holds now; the conflict clears and the
    /// next commit publishes over that copy.
    pub fn resolve(&mut self, etag: impl Into<String>, version: u64) -> Result<(), AdapterError> {
        self.control.resolve(etag, version)
    }

    /// Whether the forced-commit policy is due at `now_ms`: a size threshold crossed, or the
    /// journal unchanged for the idle threshold. Nothing past the base means nothing to commit.
    pub fn due(&self, now_ms: u64) -> bool {
        if self.since_ops == 0 {
            return false;
        }
        (self.policy.ops > 0 && self.since_ops >= self.policy.ops)
            || (self.policy.bytes > 0 && self.since_bytes >= self.policy.bytes)
            || (self.policy.idle_ms > 0 && now_ms.saturating_sub(self.newest_ms) >= self.policy.idle_ms)
    }

    /// The transport's timer: commit and publish when the policy says so. Time-free, so a desktop
    /// daemon, a browser pump and a test pass their own clock.
    pub fn tick(&mut self, now_ms: u64) -> Option<SaveAnswer> {
        if self.due(now_ms) { Some(self.commit_now()) } else { None }
    }

    /// Answer one transport message. Refusals are answers, not loop errors: a client that may not
    /// write is told so and the room keeps serving.
    pub fn handle(&mut self, inbound: Inbound) -> Outbound {
        match inbound {
            Inbound::Join => match self.join() {
                Ok(joined) => Outbound::Joined(joined),
                Err(refused) => Outbound::Refused(refused),
            },
            Inbound::Submit { actor, access, change, ms } => match self.submit(&actor, access, *change, ms) {
                Ok(accepted) => Outbound::Accepted { version: accepted.version, published: accepted.published, change: Box::new(accepted.change) },
                Err(refused) => Outbound::Refused(refused),
            },
            Inbound::Commit => Outbound::Published(self.commit_now()),
            Inbound::Publish => Outbound::Published(self.publish()),
            Inbound::Resolve { etag, version } => match self.resolve(etag, version) {
                Ok(()) => Outbound::Resolved,
                Err(refused) => Outbound::Refused(refused),
            },
        }
    }

    /// Drain the link: answer every message it has now, in order, and return how many were
    /// handled. The transport calls this on its read wakeup and `tick` on its timer.
    pub fn serve(&mut self, link: &mut dyn RoomLink) -> Result<usize, AdapterError> {
        let mut handled = 0;
        while let Some(inbound) = link.next()? {
            let outbound = self.handle(inbound);
            link.send(outbound)?;
            handled += 1;
        }
        Ok(handled)
    }
}
