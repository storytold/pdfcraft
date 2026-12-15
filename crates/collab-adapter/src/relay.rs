//! The reader tab's follow of the owner's incremental journal (increment 1.37).
//!
//! Increment 1.36 made a page room append one journal record per accepted change to its browser
//! store, and opened a second tab on the same `?page-room=` as a reader that never writes the
//! store. A reader that only reads once is stale the moment the owner edits; this module is the
//! seam that lets it follow instead — the shell polls the store for the lines after the version it
//! opened at, [`JournalFollow`] decodes and orders them, and the window applies each one through
//! [`PageReplica::follow`](crate::bridge::PageReplica::follow) without reopening the document.
//!
//! The cursor is the version, not a byte offset: a record at or below it is a poll that repeated
//! lines the reader already applied and is skipped, and a record that skips a version is refused —
//! applying it would silently diverge every later change. A gap is what a compaction or a commit
//! leaves behind (the owner rewrote the snapshot and dropped the lines it contains), and the shell
//! answers it by reopening the store, exactly as a reload would.
//!
//! Nothing here reads IndexedDB, a clock or a socket: the shell supplies the lines and the window
//! supplies the replica, so a headless test drives the same follow a browser does.
//!
//! Increment 1.38 adds a fast path beside the poll: the owner tab posts each appended line as a
//! [`RelayBeat`] on the room's broadcast channel, and a reader that receives it applies through the
//! same [`JournalFollow`] cursor. The poll stays the fallback — a channel message can be lost, and a
//! reader that opens after the owner's change has nothing to receive — so neither path is trusted
//! over the store; they only differ in latency.
//!
//! Increment 1.43 lets a reader that fell past one or more compactions catch up without reopening
//! the page: the shell reads the store's latest snapshot plus its tail, hands the rebuilt [`Store`]
//! through [`RelayFeed::push_base`], and moves the cursor to the snapshot's version
//! ([`JournalFollow::rebase`]); the window replaces its document in place from the new base.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::apply::AdapterError;
use crate::change::PdfChange;
use crate::store::{JournalRecord, Store};

/// One journal line the owner appended, decoded to the version it produced and its change. The body
/// is the same wire value a peer receives, so a hand-edited line is refused like a hand-built body.
pub fn journal_change(line: &[u8]) -> Result<(u64, PdfChange), AdapterError> {
    let record: JournalRecord =
        serde_json::from_slice(line).map_err(|error| AdapterError::Invalid(format!("a relayed journal line is invalid: {error}")))?;
    Ok((record.version, record.change()?))
}

/// One owner's message on the room's broadcast channel (increment 1.38): the version the line
/// produced and the journal line itself, verbatim. The line is the store's value, so a beat and a
/// poll carry the same bytes and go through the same cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayBeat {
    /// The version the line stands at — the line's own, re-read on the way in.
    pub version: u64,
    /// The journal line, exactly as the owner appended it.
    pub line: String,
}

impl RelayBeat {
    /// The beat for a line the owner just appended. The version is read from the line, not supplied
    /// beside it, so the two cannot disagree on the owner's side.
    pub fn of_line(line: &[u8]) -> Result<Self, AdapterError> {
        let (version, _) = journal_change(line)?;
        let line =
            std::str::from_utf8(line).map_err(|error| AdapterError::Invalid(format!("a relayed journal line is not text: {error}")))?.to_owned();
        Ok(Self { version, line })
    }

    /// The message the channel carries.
    pub fn wire(&self) -> Result<String, AdapterError> {
        serde_json::to_string(self).map_err(|error| AdapterError::Invalid(format!("could not encode a relayed beat: {error}")))
    }

    /// Decode a message the channel delivered. A beat whose named version is not its line's is
    /// refused: the channel is the owner's, but a message is data like any other.
    pub fn parse(message: &str) -> Result<Self, AdapterError> {
        let beat: Self = serde_json::from_str(message).map_err(|error| AdapterError::Invalid(format!("a relayed beat is invalid: {error}")))?;
        let (version, _) = journal_change(beat.line())?;
        if version != beat.version {
            return Err(AdapterError::Invalid(format!("a relayed beat names version {} for the line that produced {version}", beat.version)));
        }
        Ok(beat)
    }

    /// The line, as the store holds it.
    pub fn line(&self) -> &[u8] {
        self.line.as_bytes()
    }
}

/// A reader tab's cursor over the owner's journal: the last version it applied, and the changes the
/// lines after it add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalFollow {
    last: u64,
}

impl JournalFollow {
    /// Start after the version the reader opened at — the snapshot plus its tail gave it that
    /// state, so the first poll reads only what the owner wrote since.
    pub fn after(version: u64) -> Self {
        Self { last: version }
    }

    /// The last version this reader has applied; the shell aims its poll after it.
    pub fn version(&self) -> u64 {
        self.last
    }

    /// Move the cursor to the version a compacted store's snapshot and tail stand at (increment
    /// 1.43): the reader rebuilt its room from that store, so the next beat or poll names the line
    /// after it. The version only moves forward, exactly like an applied line.
    pub fn rebase(&mut self, version: u64) {
        self.last = self.last.max(version);
    }

    /// One beat off the room's broadcast channel: the same cursor rules as a poll, so the fast path
    /// and the fallback cannot disagree. A beat that repeats an applied version is quiet, and a beat
    /// that skips a version is refused exactly as a skipped journal line is — the channel is only a
    /// faster way to see lines, never a second source of truth.
    pub fn beat(&mut self, message: &str) -> Result<Vec<PdfChange>, AdapterError> {
        let beat = RelayBeat::parse(message)?;
        self.take(&[beat.line().to_vec()])
    }

    /// The changes the lines add after the cursor, oldest first. A line the cursor already passed is
    /// skipped (a poll repeated it), and a line that is not the very next version is refused: the
    /// shell reloads the store instead of applying changes out of order.
    pub fn take(&mut self, lines: &[Vec<u8>]) -> Result<Vec<PdfChange>, AdapterError> {
        let mut changes = Vec::new();
        for line in lines {
            let (version, change) = journal_change(line)?;
            if version <= self.last {
                continue;
            }
            if version != self.last.saturating_add(1) {
                return Err(AdapterError::Invalid(format!(
                    "the reader's journal skips from version {} to {version}; the store moved past its cursor",
                    self.last
                )));
            }
            self.last = version;
            changes.push(change);
        }
        Ok(changes)
    }
}

/// The lines a shell collected from the owner's journal, waiting for the window's next frame. The
/// poll runs on the browser's task queue and the window applies on its own frame, so the two meet
/// here; a page without a thread to share still uses an `Arc<Mutex<…>>`, which is one uncontended
/// lock on a single-threaded target.
#[derive(Clone, Default)]
pub struct RelayFeed {
    changes: Arc<Mutex<Vec<PdfChange>>>,
    /// A compacted store the reader must adopt as its new base (increment 1.43). The base contains
    /// every change queued before it, so pushing one drops those queued changes; changes appended
    /// after it stay in `changes` and are applied on top of the new base.
    base: Arc<Mutex<Option<Store>>>,
}

impl RelayFeed {
    /// A feed with nothing waiting.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one change the owner's journal carried.
    pub fn push(&self, change: PdfChange) {
        self.lock().push(change);
    }

    /// Queue the changes of one poll, in the owner's order.
    pub fn push_changes(&self, changes: impl IntoIterator<Item = PdfChange>) {
        self.lock().extend(changes);
    }

    /// Queue a rebased store for the window (increment 1.43): the reader fell past a compaction and
    /// read the latest snapshot plus tail instead of reloading the page. Anything still waiting in
    /// the change queue was built on the old base and is inside this one, so it is dropped.
    pub fn push_base(&self, store: Store) {
        self.lock().clear();
        *self.base.lock().unwrap_or_else(PoisonError::into_inner) = Some(store);
    }

    /// Take the rebased store waiting for the window, if any: the window rebases its page room and
    /// replaces its document in place before applying the changes queued after it.
    pub fn take_base(&self) -> Option<Store> {
        self.base.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Take every change waiting since the last call, oldest first.
    pub fn drain(&self) -> Vec<PdfChange> {
        std::mem::take(&mut *self.lock())
    }

    /// Whether the window has changes or a rebased base to apply.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty() && self.base.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<PdfChange>> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
