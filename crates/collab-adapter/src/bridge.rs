//! The browser shell's own room: the page bridge carries the participants and the cabinet is
//! whatever the build attaches (the page's `fetch` in a real browser, a test double headlessly).
//!
//! Increment 1.22 gave the loop a browser transport ([`BridgeHost`](crate::host::BridgeHost)) but
//! nothing opened it for a document a page had on screen; increments 1.24–1.27 did that for the
//! desktop's socket room. [`BridgeRoom`] is the page's counterpart: one document's room over the
//! page bridge, opened by the caller from the same [`RoomLoop`], with the same commit lock, the
//! same forced-commit policy and the same publication-retry cadence as the desktop's
//! [`HostedRoom`](crate::hosted::HostedRoom).
//!
//! The room implements [`HostedLoop`], so the browser's worker is
//! [`InlineRoom`](crate::worker::InlineRoom): a page has no thread to move the loop to, so its
//! worker calls `tick(now_ms)` on the page's clock and the page's own participant joins as a
//! [`BridgePeer`]. The window's edit path and the peers' answers are the desktop's messages, so
//! the shell code is one path whichever transport carries it.
//!
//! The browser build has no clock and no files: the caller supplies the page's milliseconds to
//! every pump, and a room directory is whatever store the shell opened for it. The 1.13 cabinet
//! contract is untouched — this module only owns the transport, the clock and the retry cadence.

use craft_live::Entry;
use pdfcraft_engine::Edit;

use crate::apply::{Access, AdapterError};
use crate::change::PdfChange;
use crate::commit::{Cabinet, SaveAnswer};
use crate::durable::{Persist, RoomPersistence};
use crate::host::{BridgeHost, BridgePeer, HostDriver, HostTransport, PeerId, Served};
use crate::replica::{Replica, Submitted};
use crate::room::{Accepted, RoomLoop};
use crate::store::Store;
use crate::view::PdfView;
use crate::worker::{HostedLoop, InlineRoom, PUBLICATION_RETRY_MS, RoomStatus};
use crate::worker_replica::WorkerReplica;

/// One document's room as the browser shell owns it: the page bridge the participants join and
/// the cabinet its commits go to.
///
/// The page's clock is not read here: [`pump_at`](Self::pump_at) takes it, and a submission
/// carries the clock of the last pump, so the forced-commit policy measures the page's time and
/// nothing in this module waits.
pub struct BridgeRoom<C: Cabinet> {
    driver: HostDriver<C, BridgeHost>,
    /// The page's clock at the last pump.
    now_ms: u64,
    /// The next pump that may retry a queued publication after a retryable refusal.
    next_publish_ms: u64,
    /// Where the shell keeps the room between page loads, when it keeps it anywhere.
    sink: Option<Box<dyn SnapshotSink>>,
    /// Where the sink's store has reached: the snapshot it holds and the records appended after it.
    persistence: RoomPersistence,
}

/// The shell's half of the page room's durability. Increment 1.35 handed the whole room over as
/// one snapshot; increment 1.36 lets a shell that can append take the journal one record at a
/// time instead of rewriting a large base on every accepted change.
///
/// A snapshot always replaces everything the sink holds, journal entries handed to `append`
/// included; a sink that does not report [`incremental`](Self::incremental) asks for the 1.35
/// behaviour, one snapshot per changed generation. IndexedDB and the shell's `store` module take
/// the incremental half; the in-memory closures in tests keep the whole-state one.
pub trait SnapshotSink {
    /// The version the snapshot stands at, then the whole room as one portable value
    /// ([`Store::snapshot`](crate::store::Store::snapshot)).
    fn store(&mut self, version: u64, snapshot: &[u8]);

    /// One journal record after the last snapshot, ready to be written as one line.
    fn append(&mut self, _version: u64, _record: &[u8]) {}

    /// Whether this sink writes [`append`](Self::append) records. A sink that does not is handed
    /// a full snapshot whenever the room changed, exactly as in increment 1.35.
    fn incremental(&self) -> bool {
        false
    }
}

impl<F: FnMut(u64, &[u8])> SnapshotSink for F {
    fn store(&mut self, version: u64, snapshot: &[u8]) {
        self(version, snapshot);
    }
}

impl<C: Cabinet> BridgeRoom<C> {
    /// The page's room over an opened loop. The socket is the page's bridge: peers are attached by
    /// whoever the shell admits, exactly as the desktop's socket admits a dialled peer.
    pub fn new(room: RoomLoop<C>) -> Self {
        Self { driver: HostDriver::new(room, BridgeHost::new()), now_ms: 0, next_publish_ms: 0, sink: None, persistence: RoomPersistence::new() }
    }

    /// Where the room's state goes between page loads. The next pump hands the sink what changed
    /// since the last one; the first pump always does, so even a room with no edits is restorable.
    pub fn set_snapshot_sink(&mut self, sink: Box<dyn SnapshotSink>) {
        self.sink = Some(sink);
        self.persistence = RoomPersistence::with_compaction(self.persistence.compact_every());
    }

    /// The shell already holds this store (a page that read it back on reload): the next change
    /// appends after it instead of rewriting the snapshot. Called once, after the sink is set.
    pub fn adopt_persisted(&mut self) {
        let _ = self.persistence.adopt(self.driver.room().store());
    }

    /// The compaction cadence this room writes at; a shell that wants a smaller journal can lower
    /// it, a test uses a small one to see the snapshot.
    pub fn set_compaction_every(&mut self, every: usize) {
        self.persistence = RoomPersistence::with_compaction(every);
    }

    /// Hand the sink what the store gained since the last call. Returns whether anything was
    /// written; an unchanged room writes nothing.
    pub fn persist(&mut self) -> Result<bool, AdapterError> {
        let Some(sink) = self.sink.as_mut() else { return Ok(false) };
        let store = self.driver.room().store();
        // A sink that cannot append is handed the whole room once per changed generation, which
        // is exactly the 1.35 contract.
        let plan = if sink.incremental() {
            self.persistence.plan(store)?
        } else {
            match self.persistence.plan(store)? {
                Persist::Unchanged => Persist::Unchanged,
                _ => Persist::Compact(store.journal_version()?, store.snapshot()?),
            }
        };
        match plan {
            Persist::Unchanged => return Ok(false),
            Persist::Append(records) => {
                for (version, record) in records {
                    sink.append(version, &record);
                }
            }
            Persist::Compact(version, snapshot) => sink.store(version, &snapshot),
        }
        Ok(true)
    }

    /// The host's end of one participant's bridge: the page attaches a peer when it connects.
    pub fn attach(&mut self) -> BridgePeer {
        self.driver.transport_mut().attach()
    }

    /// The forced-commit policy this room chose (the room's default until called).
    pub fn set_policy(&mut self, policy: crate::room::CommitPolicy) {
        self.driver.set_policy(policy);
    }

    /// The loop behind the page bridge, for the shell's own state.
    pub fn room(&self) -> &RoomLoop<C> {
        self.driver.room()
    }

    /// The last accepted version.
    pub fn version(&self) -> u64 {
        self.driver.room().version()
    }

    /// The epoch of the committed base.
    pub fn epoch(&self) -> u64 {
        self.driver.room().epoch()
    }

    /// The participants still connected.
    pub fn peers(&self) -> Vec<PeerId> {
        self.driver.transport().peers()
    }

    /// The last refused publication, when the cabinet answered `409`.
    pub fn conflict(&self) -> Option<&str> {
        self.driver.room().conflict()
    }

    /// Whether a base waits for the cabinet.
    pub fn pending(&self) -> bool {
        self.driver.room().pending()
    }

    /// Whether the cabinet is known to hold this room's base; see
    /// [`HostedRoom::published`](crate::hosted::HostedRoom::published).
    pub fn published(&self) -> bool {
        self.driver.room().control().cabinet().is_some()
    }

    /// Why the room stopped accepting changes, when a journal write failed after an apply.
    pub fn poisoned(&self) -> Option<&str> {
        self.driver.room().poisoned()
    }

    /// Serve the page's frames and tick the forced-commit policy on the page's clock. A base the
    /// cabinet refused for a retryable reason is published again on the retry cadence: the
    /// forced-commit policy alone would never look at it once the journal is empty.
    pub fn pump_at(&mut self, now_ms: u64) -> Result<Served, AdapterError> {
        self.now_ms = now_ms;
        let mut served = self.driver.pump(now_ms)?;
        if self.driver.room().pending() && now_ms >= self.next_publish_ms {
            let answer = self.driver.room_mut().publish();
            // The retry is a publication the page did not ask for; the worker's update carries it
            // so the window learns the base reached the cabinet, exactly as a forced commit does.
            if served.committed.is_none() {
                served.committed = Some(answer);
            }
            self.next_publish_ms = now_ms.saturating_add(PUBLICATION_RETRY_MS);
        }
        // The page's store is persisted here, on the frame that served the change: a snapshot
        // failure must not stop the room, and the next changed generation retries it.
        let _ = self.persist();
        Ok(served)
    }

    /// The commit lock, as the page's Save calls it: the room's replica becomes the base at its
    /// last accepted version, the journal is dropped and the base goes to the publication queue.
    pub fn commit_now(&mut self) -> SaveAnswer {
        let answer = self.driver.room_mut().commit_now();
        // A refusal just asked the cabinet: the next attempt is the retry cadence away, not the
        // very next tick, so a cabinet that is down is not hammered by every frame.
        self.next_publish_ms = self.now_ms.saturating_add(PUBLICATION_RETRY_MS);
        answer
    }

    /// Publish what the queue holds without a new commit: the retry cadence, or a window that
    /// asks for the queued base again.
    pub fn publish_now(&mut self) -> SaveAnswer {
        self.driver.room_mut().publish()
    }

    /// The document as the room stands now — its committed base plus every journaled change.
    pub fn base_bytes(&self) -> Result<Vec<u8>, AdapterError> {
        self.driver.room().room().save()
    }

    /// Reopen the room on a store the reader caught up to (increment 1.43), and answer the
    /// document bytes of that new base so the shell can replace its window in place.
    pub fn rebase(&mut self, store: Store) -> Result<Vec<u8>, AdapterError> {
        self.driver.room_mut().rebase(store)?;
        let every = self.persistence.compact_every();
        self.persistence = RoomPersistence::with_compaction(every);
        self.persistence.adopt(self.driver.room().store())?;
        self.base_bytes()
    }

    /// Accept one change the window itself made: the same role, bounds, journal record and forced
    /// commit order a peer's submission takes.
    pub(crate) fn submit_local(&mut self, actor: &str, change: PdfChange) -> Result<Accepted, AdapterError> {
        let ms = self.now_ms;
        self.driver.room_mut().submit(actor, Access::Edit, change, ms)
    }

    /// The changes peers submitted since the last call, oldest first, with their accepted versions.
    pub(crate) fn take_accepted(&mut self) -> Vec<(u64, PdfChange)> {
        self.driver.take_accepted()
    }

    /// Send a change the window itself had accepted to every peer still connected.
    pub(crate) fn broadcast(&mut self, version: u64, change: &PdfChange) -> Result<(), AdapterError> {
        self.driver.broadcast(version, change)
    }
}

/// The page's room as the worker sees it: the bridge transport behind the same contract the
/// desktop's socket room implements.
impl<C: Cabinet> HostedLoop for BridgeRoom<C> {
    fn pump_at(&mut self, now_ms: u64) -> Result<Served, AdapterError> {
        BridgeRoom::pump_at(self, now_ms)
    }

    /// The page's clock has no timer to read: the room stores the one the last pump carried.
    fn set_now(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    fn elapsed_ms(&self) -> u64 {
        self.now_ms
    }

    fn submit_local(&mut self, actor: &str, change: PdfChange) -> Result<Accepted, AdapterError> {
        BridgeRoom::submit_local(self, actor, change)
    }

    fn take_accepted(&mut self) -> Vec<(u64, PdfChange)> {
        BridgeRoom::take_accepted(self)
    }

    fn broadcast(&mut self, version: u64, change: &PdfChange) -> Result<(), AdapterError> {
        BridgeRoom::broadcast(self, version, change)
    }

    fn commit_now(&mut self) -> SaveAnswer {
        BridgeRoom::commit_now(self)
    }

    fn publish_now(&mut self) -> SaveAnswer {
        BridgeRoom::publish_now(self)
    }

    fn base_bytes(&self) -> Result<Vec<u8>, AdapterError> {
        BridgeRoom::base_bytes(self)
    }

    fn version(&self) -> u64 {
        BridgeRoom::version(self)
    }

    fn pending(&self) -> bool {
        BridgeRoom::pending(self)
    }

    fn published(&self) -> bool {
        BridgeRoom::published(self)
    }

    fn conflict(&self) -> Option<&str> {
        BridgeRoom::conflict(self)
    }

    fn poisoned(&self) -> Option<&str> {
        BridgeRoom::poisoned(self)
    }

    fn peers(&self) -> Vec<PeerId> {
        BridgeRoom::peers(self)
    }
}

/// The page window's own edit path (increment 1.29): the same [`WorkerReplica`] the desktop room
/// wraps, driven by an [`InlineRoom`] on the page's clock instead of a worker thread.
///
/// The shell opens a [`BridgeRoom`], hands it here, and ticks the replica once a frame with the
/// page's milliseconds. `tick` runs the inline loop first — the queued submissions, the bridge's
/// frames and the forced-commit policy — and then reads the answers; so a page's own edit reaches
/// the room and the peers, a peer's accepted change becomes the window edit that shows it, and a
/// Save's commit lock answer arrives on a later frame exactly as on the desktop. The page attaches
/// its participants through [`attach`](Self::attach); they join, submit and commit over the same
/// wire the socket carries.
pub struct PageReplica<C: Cabinet> {
    /// The page's loop: the bridge transport and its clock.
    room: InlineRoom<BridgeRoom<C>>,
    /// The window's copy and edit path, shared with the desktop's replica.
    core: WorkerReplica,
    /// A tab that found the room owned by another one (increment 1.36): it serves the document and
    /// receives the room's edits, and every write it is asked for is refused.
    read_only: bool,
}

impl<C: Cabinet> PageReplica<C> {
    /// Bind the window's copy to the page's room. `file` names the document for the engine and
    /// the errors; `actor` is the name the page's own submissions carry.
    pub fn new(room: BridgeRoom<C>, file: &str, actor: impl Into<String>) -> Result<Self, AdapterError> {
        Self::with_access(room, file, actor, false)
    }

    /// The same room as a reader (increment 1.36): a second tab on the same `?page-room=` reads
    /// the state the first one stored and refuses to write, so it cannot overwrite the snapshot
    /// or race the tab that owns the room. Its `submit`, `undo`, `redo` and Save answer
    /// [`AdapterError::ReadOnly`].
    pub fn reader(room: BridgeRoom<C>, file: &str, actor: impl Into<String>) -> Result<Self, AdapterError> {
        Self::with_access(room, file, actor, true)
    }

    fn with_access(room: BridgeRoom<C>, file: &str, actor: impl Into<String>, read_only: bool) -> Result<Self, AdapterError> {
        let bytes = room.base_bytes()?;
        let status = RoomStatus::of(&room);
        let (inline, worker) = InlineRoom::new(room);
        let core = WorkerReplica::new(worker, file, bytes, actor, status)?;
        Ok(Self { room: inline, core, read_only })
    }

    /// Whether this tab only reads the room.
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Apply one change the owner's journal carried to this reader's copy, without submitting it:
    /// the window edit that shows it, or `None` for a change that draws nothing. This is the
    /// reader tab's follow (increment 1.37) — the change is already the room's, so it is not
    /// queued on the bridge and the store is not written. Only a reader follows: a writer's copy
    /// already holds its own accepted changes, and applying them again would double them.
    pub fn follow(&mut self, change: &PdfChange) -> Result<Option<Edit>, AdapterError> {
        if !self.read_only {
            return Err(AdapterError::Invalid("only a reader tab follows another tab's journal".to_owned()));
        }
        self.core.follow(change)
    }

    /// Rebase this reader's copy onto a compacted store without reopening the page (increment
    /// 1.43): the room adopts the store's snapshot plus tail, the window opens the new base, and
    /// the bytes are returned for the shell to replace the document it shows in place. A writer
    /// refuses: it never jumps over its own journal.
    pub fn rebase_from(&mut self, store: Store) -> Result<Vec<u8>, AdapterError> {
        if !self.read_only {
            return Err(AdapterError::Invalid("only a reader tab rebases from the store".to_owned()));
        }
        let bytes = self.room.room_mut().rebase(store)?;
        let status = RoomStatus::of(self.room.room());
        self.core.rebase(bytes.clone(), status)?;
        Ok(bytes)
    }

    /// The host's end of one participant's bridge: the page admits a peer when it connects.
    pub fn attach(&mut self) -> BridgePeer {
        self.room.room_mut().attach()
    }

    /// Tick the page's loop and read what it reported since the last tick. The page's clock is the
    /// caller's; the forced-commit policy and the publication retry run on it.
    pub fn tick(&mut self, now_ms: u64) -> Result<Served, AdapterError> {
        self.room.tick(now_ms)?;
        self.core.pump()
    }

    /// The participants still connected.
    pub fn peers(&self) -> Vec<PeerId> {
        self.room.room().peers()
    }

    /// The last accepted version, as the room last reported it.
    pub fn version(&self) -> u64 {
        self.core.status().version
    }

    /// The cabinet's last refusal, when it answered `409`.
    pub fn conflict(&self) -> Option<&str> {
        self.core.status().conflict.as_deref()
    }

    /// Whether a base waits for the cabinet.
    pub fn pending(&self) -> bool {
        self.core.status().pending
    }

    /// Whether the cabinet is known to hold this room's base.
    pub fn published(&self) -> bool {
        self.core.status().published
    }

    /// Why the room stopped accepting changes.
    pub fn poisoned(&self) -> Option<&str> {
        self.core.status().poisoned.as_deref()
    }

    /// File › Save: queue the room's commit lock and publication, answered on a later tick.
    pub fn request_commit(&mut self) -> Result<(), AdapterError> {
        if self.read_only {
            return Err(AdapterError::ReadOnly);
        }
        self.core.request_commit()
    }

    /// Queue a publication of what the queue already holds, with no new commit.
    pub fn request_publish(&mut self) -> Result<(), AdapterError> {
        if self.read_only {
            return Err(AdapterError::ReadOnly);
        }
        self.core.request_publish()
    }

    /// The Save answers the room handed over, oldest first, each with the base it committed.
    pub fn take_commits(&mut self) -> Vec<(SaveAnswer, Option<Vec<u8>>)> {
        self.core.take_commits()
    }

    /// The publications the room ran on its own since the last call.
    pub fn take_published(&mut self) -> Option<SaveAnswer> {
        self.core.take_published()
    }

    /// The submissions the room refused since the last call, with the reason it gave.
    pub fn take_refusals(&mut self) -> Vec<String> {
        self.core.take_refusals()
    }
}

impl<C: Cabinet> Replica for PageReplica<C> {
    fn view(&self) -> PdfView {
        self.core.view()
    }

    fn base(&self) -> Result<Vec<u8>, AdapterError> {
        self.core.base()
    }

    fn submit(&mut self, edit: &Edit) -> Result<Submitted, AdapterError> {
        if self.read_only {
            return Err(AdapterError::ReadOnly);
        }
        self.core.submit(edit)
    }

    fn receive(&mut self, entry: &Entry) -> Result<Option<Edit>, AdapterError> {
        self.core.receive(entry)
    }

    fn catch_up(&mut self) -> Result<Vec<Edit>, AdapterError> {
        self.core.catch_up()
    }

    fn can_undo(&self) -> bool {
        self.core.can_undo()
    }

    fn can_redo(&self) -> bool {
        self.core.can_redo()
    }

    fn undo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        if self.read_only {
            return Err(AdapterError::ReadOnly);
        }
        self.core.undo()
    }

    fn redo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        if self.read_only {
            return Err(AdapterError::ReadOnly);
        }
        self.core.redo()
    }
}
