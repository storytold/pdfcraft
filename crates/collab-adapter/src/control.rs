//! The daemon's control plane: the durable room state, its journal, and the publication queue that
//! takes a committed base to the cabinet.
//!
//! This is increment 1.20's half of `adapters.md` §5 that the adapter did not have yet. The model
//! (increments 1–1.19) and the app's Save ([`SessionSave`](crate::SessionSave)) are unchanged; what
//! is new is that the base, the journal and the cabinet marker live on disk ([`Store`], increment
//! 1.20) and that a publication is a durable, ordered object rather than a slot in one process.
//!
//! The split the old daemon proved is kept:
//!
//! - [`Control::commit`] is the commit lock. It writes the base and truncates the journal, and
//!   queues the base for publication. Nothing leaves the process here, so a room keeps accepting
//!   changes while a cabinet is slow or down.
//! - [`Control::publish`] is the publication, run after the lock is released. It walks the queue
//!   oldest first, so a newer base never overtakes the one whose answer was lost; on
//!   `committed {version, etag}` the marker advances and the queue drains, on a retryable failure
//!   the base stays queued with the same `fileId:version:sha256` key, on `409` the queue empties
//!   and the conflict is what the interface shows (the room stays dirty).
//! - [`Control::open`] is the restart, i.e. the reconnect of a daemon: the queue is rebuilt from
//!   `CURRENT` vs `CABINET`, so a base whose POST was interrupted is republished with the key the
//!   interrupted attempt would have sent, and a marker ahead of the base (or one whose digest does
//!   not match) is refused instead of overwritten.

use std::collections::VecDeque;

use crate::apply::AdapterError;
use crate::change::PdfChange;
use crate::commit::{Cabinet, CabinetLink, Committed, RoomBase, SaveAnswer, sha256};
use crate::store::{CabinetCopy, Replay, Store};

/// One committed base the cabinet has not taken yet: the bytes and the version they were committed
/// at, kept as a snapshot so a later commit cannot change what is being published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub version: u64,
    pub epoch: u64,
    pub bytes: Vec<u8>,
}

/// A room's control plane: the store, the cabinet link and the publications waiting for it.
pub struct Control<C> {
    store: Store,
    link: CabinetLink<C>,
    /// Bases the cabinet has not accepted, oldest first: at most the unanswered one and the newest
    /// a later commit put behind it (the middle is superseded by the tail).
    queue: VecDeque<Pending>,
    /// The last refusal, as the interface shows it. A `409` and an external change both land here;
    /// only an accepted publication clears it.
    conflict: Option<String>,
    /// A marker the process could not write after the cabinet accepted the bytes. The publication
    /// itself is not lost: the base is ahead of the older marker, so the next open republishes the
    /// same key and the cabinet deduplicates it.
    store_fault: Option<String>,
}

impl<C: Cabinet> Control<C> {
    /// Open a room directory and rebuild the publication queue from what is on disk. A base ahead
    /// of `CABINET` is queued at once — that is the commit whose POST a restart interrupted — and a
    /// marker the base cannot explain is a conflict, not a publication.
    pub fn open(cabinet: C, file: impl Into<String>, store: Store) -> Result<Self, AdapterError> {
        let file = file.into();
        let copy = store.cabinet().cloned();
        let link = match &copy {
            // Only a copy the cabinet itself named: a seed's own tag is not an `expectedVersion`.
            Some(copy) if copy.expected.is_some() => CabinetLink::from_copy(cabinet, file, copy.expected_version(), copy.etag.clone()),
            _ => CabinetLink::new(cabinet, file),
        };
        let mut control = Self { store, link, queue: VecDeque::new(), conflict: None, store_fault: None };
        control.resume()?;
        Ok(control)
    }

    /// The room's store, for the caller that writes the journal.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The file this room commits, kept beside the cabinet link.
    pub fn file(&self) -> &str {
        self.link.file()
    }

    /// Replace the store with a base a reader caught up to (increment 1.43). The link keeps its
    /// file; the publication queue and the conflict are for a writer and are cleared.
    pub(crate) fn rebase(&mut self, store: Store) {
        self.store = store;
        self.queue.clear();
        self.conflict = None;
        self.store_fault = None;
    }

    /// The version and epoch of the committed base.
    pub fn base_state(&self) -> (u64, u64) {
        self.store.base_state()
    }

    /// What the cabinet is known to hold.
    pub fn cabinet(&self) -> Option<&CabinetCopy> {
        self.store.cabinet()
    }

    /// The last refused publication (a `409` or an external change), as the interface shows it.
    pub fn conflict(&self) -> Option<&str> {
        self.conflict.as_deref()
    }

    /// A cabinet marker that could not be written after an accepted publication.
    pub fn store_fault(&self) -> Option<&str> {
        self.store_fault.as_deref()
    }

    /// Whether the committed base is somewhere the cabinet does not have it: waiting in the queue
    /// or stopped by a conflict.
    pub fn dirty(&self) -> bool {
        self.store.unpublished() || self.conflict.is_some()
    }

    /// Whether a base is waiting for the cabinet.
    pub fn pending(&self) -> bool {
        !self.queue.is_empty()
    }

    /// The version of the base waiting for the cabinet, when one is.
    pub fn pending_version(&self) -> Option<u64> {
        self.queue.front().map(|pending| pending.version)
    }

    /// The base and journal tail a fresh room replays.
    pub fn replay(&self) -> Result<Replay, AdapterError> {
        self.store.replay()
    }

    /// Append one accepted change to the journal and sync it: the room acknowledges the change only
    /// after this returns.
    pub fn record(&mut self, version: u64, actor: &str, change: &PdfChange, ms: u64) -> Result<(), AdapterError> {
        self.store.record(version, actor, change, ms)
    }

    /// The commit lock: write `bytes` as the base at `version`/`epoch`, drop the journal entries it
    /// contains, and queue the base for publication. A commit into a cabinet copy this room cannot
    /// explain is refused before the base is written, so the cabinet's copy is never overwritten by
    /// a room that lost track of it.
    pub fn commit(&mut self, version: u64, epoch: u64, bytes: Vec<u8>) -> Result<(), AdapterError> {
        if let Some(reason) = &self.external_change()? {
            return Err(AdapterError::Conflict(reason.clone()));
        }
        if version <= self.store.base_state().0 {
            return Err(AdapterError::Invalid(format!(
                "the base version must advance: the room is at {} and the commit names {version}",
                self.store.base_state().0
            )));
        }
        self.store.write_base(version, epoch, &bytes)?;
        // The journal entries the base now contains are skipped by version on replay, so a failed
        // truncate costs space, not correctness, and must not fail a commit whose base is written.
        let _ = self.store.truncate(version);
        self.queue.push_back(Pending { version, epoch, bytes });
        while self.queue.len() > 2 {
            // Keep the unanswered base and the newest one: the middle is superseded by the tail.
            let _ = self.queue.remove(1);
        }
        Ok(())
    }

    /// Publish the room's replica rather than a window build: `room.base()` is
    /// `PdfAdapter::save`, the bytes every participant applied.
    pub fn commit_room(&mut self, version: u64, epoch: u64, room: &dyn RoomBase) -> Result<(), AdapterError> {
        let bytes = room.base()?;
        self.commit(version, epoch, bytes)
    }

    /// Publish what the commit lock queued, oldest first. `Idle` when nothing waited.
    pub fn publish(&mut self) -> SaveAnswer {
        self.flush()
    }

    /// Publish again after a reconnect, without a new commit.
    pub fn retry(&mut self) -> SaveAnswer {
        self.flush()
    }

    /// An operator's resolution of a conflict: name the copy the cabinet holds now, by its etag and
    /// its numbering. The room's base stays where it is, the conflict clears, and the next commit
    /// publishes the base over that copy instead of over the version the room expected.
    pub fn resolve(&mut self, etag: impl Into<String>, version: u64) -> Result<(), AdapterError> {
        let etag = etag.into();
        let (base, _) = self.store.base_state();
        let sha256 = self.store.base()?.map(|bytes| sha256(&bytes));
        self.store.set_cabinet(Some(CabinetCopy { version: base, etag: etag.clone(), expected: Some(version), sha256 }))?;
        self.link.expects(Some(etag));
        self.queue.clear();
        self.conflict = None;
        Ok(())
    }

    /// Why the room must not publish over the cabinet's copy, when it must not: the cabinet is
    /// ahead of the room's base, or the copy at the same version is not the bytes this room wrote
    /// (a file changed outside the session). `Ok(None)` when the base and the marker agree.
    pub fn external_change(&self) -> Result<Option<String>, AdapterError> {
        let Some(copy) = self.store.cabinet() else { return Ok(None) };
        let (version, _) = self.store.base_state();
        if version < copy.version {
            return Ok(Some(format!(
                "the cabinet holds version {} and this room's base is {version}; open the cabinet's copy instead",
                copy.version
            )));
        }
        if version > copy.version {
            return Ok(None);
        }
        let (Some(expected), Some(bytes)) = (copy.sha256.as_deref(), self.store.base()?) else { return Ok(None) };
        if sha256(&bytes) == expected {
            Ok(None)
        } else {
            Ok(Some("the cabinet's copy changed outside the session; save a copy instead of committing".to_owned()))
        }
    }

    /// Put the base on disk back in the queue when the cabinet never took it, and refuse a marker
    /// the base cannot explain.
    fn resume(&mut self) -> Result<(), AdapterError> {
        let (version, epoch) = self.store.base_state();
        if let Some(reason) = self.external_change()? {
            self.conflict = Some(reason);
            return Ok(());
        }
        let taken = self.store.cabinet().map_or(0, |copy| copy.version);
        if version > taken {
            let bytes =
                self.store.base()?.ok_or_else(|| AdapterError::Invalid(format!("CURRENT names version {version} but its base cannot be read")))?;
            self.queue.push_back(Pending { version, epoch, bytes });
        }
        Ok(())
    }

    fn flush(&mut self) -> SaveAnswer {
        let Some(pending) = self.queue.front().cloned() else { return SaveAnswer::Idle };
        match self.link.commit_at(pending.version, pending.bytes.clone()) {
            Ok(committed) => {
                self.queue.pop_front();
                if let Err(error) = self.settle(pending.version, &pending.bytes, &committed) {
                    self.store_fault = Some(error.to_string());
                }
                self.conflict = None;
                // A newer base queued behind an accepted one is published now: that is the queue's
                // job, and the answer is the last attempt's.
                match self.flush() {
                    SaveAnswer::Idle => SaveAnswer::Committed(committed),
                    other => other,
                }
            }
            Err(error @ AdapterError::Conflict(_)) => {
                // The same expectedVersion cannot succeed until the copy is resolved: the queue is
                // emptied and the room stays dirty, which is what the caller shows.
                self.queue.clear();
                self.conflict = Some(error.to_string());
                SaveAnswer::Refused(error)
            }
            // A page's `fetch` (increment 1.34) answers on a later frame: the base keeps its place
            // at the front of the queue and the next publication reads the answer.
            Err(AdapterError::Pending) => SaveAnswer::Pending,
            Err(error) => SaveAnswer::Refused(error),
        }
    }

    /// Record what the cabinet now holds after accepting `version`. A marker that cannot be written
    /// is not a lost publication: the cabinet has the bytes, and the next open sees the same base
    /// ahead of an older marker and republishes the same key, which the cabinet deduplicates.
    fn settle(&mut self, version: u64, bytes: &[u8], committed: &Committed) -> Result<(), AdapterError> {
        let copy = CabinetCopy { version, etag: committed.etag.clone(), expected: Some(committed.version), sha256: Some(sha256(bytes)) };
        self.store.set_cabinet(Some(copy))
    }
}
