//! The page room's durable state as its shell writes it (increment 1.36): one snapshot and the
//! journal after it, so a page appends one record per accepted change instead of rewriting the
//! whole room — base bytes included — on every frame that moved it.
//!
//! The adapter already owns the state ([`Store`]) and can hand it over as one portable snapshot
//! ([`Store::snapshot`]), which is all a small room needs. A page's browser store is different:
//! a big PDF's base is megabytes and an annotation is bytes, so the shell writes the snapshot
//! once and then appends
//! [`journal_wire_after`](Store::journal_wire_after) records. [`RoomPersistence`] decides which
//! of the two a changed store needs and remembers the position the shell has reached:
//!
//! - the first pump writes the snapshot, so even an untouched room is restorable;
//! - an accepted change with no new base appends its record only;
//! - every [`COMPACT_EVERY`] appended records — or a commit, which writes a new base and clears
//!   the journal — rewrite the snapshot and drop the records it now contains.
//!
//! The shell's store is the judge of what a snapshot means; this module never touches IndexedDB
//! or a directory. A reload reads the snapshot and the journal entries after it and rebuilds the
//! room with [`Store::from_snapshot_with_tail`], which is the same replay a disk room does.

use crate::apply::AdapterError;
use crate::store::Store;

/// How many appended records accumulate before the snapshot is rewritten and the journal after it
/// dropped. A commit compacts regardless: its new base leaves no journal to append to.
pub const COMPACT_EVERY: usize = 32;

/// What a changed store needs from its shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Persist {
    /// The store has not moved since the last call.
    Unchanged,
    /// The journal records after the snapshot, oldest first, each ready to be written as one line.
    Append(Vec<(u64, Vec<u8>)>),
    /// The version the snapshot stands at, then the whole room as one snapshot; the records
    /// appended before it are inside it now. The version travels with it, so a shell keeps a cheap
    /// marker for a reader tab instead of parsing a base it never applies.
    Compact(u64, Vec<u8>),
}

/// The position a shell's store has reached: the snapshot it holds and the journal records after
/// it. One per page room, on the room's side of the bridge.
#[derive(Debug, Clone)]
pub struct RoomPersistence {
    /// The last journal version the shell holds, whether it came in a snapshot or an append.
    last_version: u64,
    /// Appended records since the snapshot that holds them.
    since_compact: usize,
    compact_every: usize,
    /// The base the last snapshot described; a commit moves it, so the next write is a snapshot.
    base: Option<(u64, u64)>,
    /// The store generation last planned, so an unchanged room writes nothing.
    generation: Option<u64>,
}

impl Default for RoomPersistence {
    fn default() -> Self {
        Self::new()
    }
}

impl RoomPersistence {
    /// The room's default cadence: a snapshot every [`COMPACT_EVERY`] journaled changes.
    pub fn new() -> Self {
        Self::with_compaction(COMPACT_EVERY)
    }

    /// The same rules with a different cadence; `every` is at least one, so a shell that asks for
    /// `0` still rewrites a snapshot instead of spinning on appends.
    pub fn with_compaction(every: usize) -> Self {
        Self { last_version: 0, since_compact: 0, compact_every: every.max(1), base: None, generation: None }
    }

    /// The shell already holds this store (it read it back from its own storage on reload): the
    /// next change appends after what is there instead of writing the snapshot again.
    pub fn adopt(&mut self, store: &Store) -> Result<(), AdapterError> {
        self.generation = Some(store.generation());
        self.base = Some(store.base_state());
        self.last_version = store.journal_version()?;
        self.since_compact = 0;
        Ok(())
    }

    /// What the shell should write for this store, and where that leaves it. Calling it twice on
    /// an unchanged store answers [`Persist::Unchanged`], so a page that pumps every frame writes
    /// once per change.
    pub fn plan(&mut self, store: &Store) -> Result<Persist, AdapterError> {
        let generation = store.generation();
        if self.generation == Some(generation) {
            return Ok(Persist::Unchanged);
        }
        let base = store.base_state();
        if self.base != Some(base) {
            return self.compact(store);
        }
        let records = store.journal_wire_after(self.last_version)?;
        if records.is_empty() {
            // The marker (`CABINET`) moved without a change: only a snapshot carries it.
            return self.compact(store);
        }
        self.last_version = records.last().map_or(self.last_version, |(version, _)| *version);
        self.since_compact += records.len();
        if self.since_compact < self.compact_every {
            self.generation = Some(generation);
            return Ok(Persist::Append(records));
        }
        self.compact(store)
    }

    fn compact(&mut self, store: &Store) -> Result<Persist, AdapterError> {
        let snapshot = store.snapshot()?;
        let version = store.journal_version()?;
        self.base = Some(store.base_state());
        self.last_version = version;
        self.since_compact = 0;
        self.generation = Some(store.generation());
        Ok(Persist::Compact(version, snapshot))
    }

    /// The cadence this shell writes at, for a shell that reports its own scheduling.
    pub fn compact_every(&self) -> usize {
        self.compact_every
    }
}
