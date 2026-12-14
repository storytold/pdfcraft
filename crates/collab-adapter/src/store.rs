//! Durable room state: one committed base per version, the journal of changes accepted after it,
//! and what the cabinet is known to hold. This is the daemon's half of the control plane
//! (increment 1.20); the model and the session stay where increments 1–1.19 put them.
//!
//! ```text
//! <dir>/
//!   CURRENT                 {"version":N,"epoch":E} — the base to load
//!   versions/<N>/file.pdf   the document at version N
//!   journal.jsonl           {"version":N,"actor":"…","change":{…},"ms":…} per accepted change
//!   CABINET                 {"version":N,"etag":"…","sha256":"…"} — what the cabinet holds
//! ```
//!
//! The layout is what makes a crash between "write the base" and "replace `CURRENT`" harmless: the
//! new base is a new file, so until `CURRENT` moves the old base is still the one loaded and the
//! whole journal replays on top of it. After `CURRENT` moves, records at or below that version are
//! skipped, so neither window applies a change twice.
//!
//! A record is written and synced before the room acknowledges the change. A journal line that is
//! not valid JSON is tolerated only as the last line of the file: that is a torn write of a change
//! the client was never told about. A broken line anywhere else stops the room from opening.
//!
//! The base is written with the engine's own bytes ([`crate::PdfAdapter::save`]), so what the
//! cabinet receives is precisely what every participant applied. `CABINET` is kept apart from
//! `CURRENT` because a commit writes the base first and the cabinet accepts it afterwards: between
//! those two steps the base is ahead of the cabinet, and the room must still know that it is dirty.
//!
//! Increment 1.35 adds the second backing: a browser has no directory to write, so the same state
//! can live in memory and travel as a portable snapshot ([`Store::snapshot`], [`Store::from_snapshot`])
//! that the page's shell persists in IndexedDB and reads back on reload. Every method keeps its
//! contract whichever backing it runs on; `generation` lets the shell persist only when something
//! changed.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::apply::AdapterError;
use crate::change::PdfChange;

/// The marker naming the base to load.
pub const CURRENT: &str = "CURRENT";
/// The append-only record of changes accepted after that base.
pub const JOURNAL: &str = "journal.jsonl";
/// What the cabinet holds for this file.
pub const CABINET: &str = "CABINET";

/// The version and epoch of the committed base, as `CURRENT` holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Current {
    version: u64,
    epoch: u64,
}

/// What the cabinet holds for this file: the version of the copy it has and that copy's etag.
///
/// `version` is the room's own version of the published base (what `CURRENT` counts), while
/// `expected` is the number the cabinet gave that copy. They are equal until an operator resolves
/// a conflict with a version the cabinet assigned outside the session; after that the next
/// publication must send the cabinet's number as its `expectedVersion` and keep the room's number
/// for the dirty check after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CabinetCopy {
    pub version: u64,
    pub etag: String,
    /// The cabinet's numbering of this copy. Absent in a marker written before conflicts could be
    /// resolved: then the two numbers agreed.
    #[serde(default)]
    pub expected: Option<u64>,
    /// The SHA-256 (lowercase hex) of the bytes this marker describes. The room's own digest, not
    /// the cabinet's: it is what lets a later commit that names the same bytes with a newer tag be
    /// recognised as our own publication rather than an external change (a commit whose answer was
    /// lost, or a re-open of the same file).
    #[serde(default)]
    pub sha256: Option<String>,
}

impl CabinetCopy {
    /// The number to send as `expectedVersion` for the next publication.
    pub fn expected_version(&self) -> u64 {
        self.expected.unwrap_or(self.version)
    }
}

/// One accepted change as the journal stores it: the version it produced, who submitted it, the
/// wire body the room broadcast, and when the room accepted it (wall-clock milliseconds, so the
/// idle threshold is a state that survives a restart; a record written before this field existed
/// reads as `0` and arms no clock).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalRecord {
    pub version: u64,
    pub actor: String,
    #[serde(rename = "change")]
    pub body: Value,
    #[serde(default)]
    pub ms: u64,
}

impl JournalRecord {
    /// The typed change this record carries. The projection's own bounds are checked on the way
    /// in, so a hand-edited journal is refused like a hand-built wire body.
    pub fn change(&self) -> Result<PdfChange, AdapterError> {
        PdfChange::from_value(&self.body)
    }
}

/// One record the room replays, with its change already parsed.
#[derive(Debug, Clone, PartialEq)]
pub struct Replayed {
    pub version: u64,
    pub actor: String,
    pub change: PdfChange,
    pub ms: u64,
}

/// What a room reads back on open: the committed base and the changes the journal adds to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Replay {
    /// The base bytes, when a base was committed.
    pub base: Option<Vec<u8>>,
    /// The version and epoch the base was committed at; `(0, 0)` before the first base.
    pub version: u64,
    pub epoch: u64,
    /// The records after that version, oldest first: the tail the room reapplies.
    pub records: Vec<Replayed>,
}

/// A room's state on disk: the directory and the two markers the process caches.
#[derive(Debug, Clone)]
struct Disk {
    dir: PathBuf,
    current: Option<Current>,
    cabinet: Option<CabinetCopy>,
}

/// A room's state in memory: the browser's backing. A page has no directory, and its shell is the
/// one that persists the snapshot wherever its platform keeps files.
#[derive(Debug, Clone, Default)]
struct Memory {
    current: Option<Current>,
    cabinet: Option<CabinetCopy>,
    base: Option<Vec<u8>>,
    journal: Vec<JournalRecord>,
}

/// Where a room keeps its state. The control plane asks the same questions of both.
#[derive(Debug, Clone)]
enum Backing {
    Disk(Disk),
    Memory(Memory),
}

/// A room's state. Not `Sync`: the room owns its adapter and the transport serialises calls, so one
/// writer appends to the journal and replaces the base.
#[derive(Debug, Clone)]
pub struct Store {
    backing: Backing,
    /// Bumped by every write: a shell that stores snapshots elsewhere persists only when it moved.
    generation: u64,
}

impl Store {
    /// Open (and create) a room directory. A `CURRENT` or `CABINET` file that exists but cannot be
    /// read or parsed is an error: guessing the base would risk replaying changes on top of the
    /// wrong document, and treating a broken marker as "not recorded" would disable the dirty
    /// check.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, AdapterError> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(|error| io_error(&dir, "create", error))?;
        let path = dir.join(CURRENT);
        let current = match fs::read_to_string(&path) {
            Ok(text) => Some(
                serde_json::from_str::<Current>(&text)
                    .map_err(|error| AdapterError::Invalid(format!("{} is not a valid CURRENT file: {error}", path.display())))?,
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(io_error(&path, "read", error)),
        };
        let cabinet = read_cabinet(&dir)?;
        Ok(Self { backing: Backing::Disk(Disk { dir, current, cabinet }), generation: 0 })
    }

    /// A room whose state lives only as long as this value: the browser's backing. Nothing is read
    /// from or written to a directory; the shell moves the state with [`snapshot`](Self::snapshot)
    /// and [`from_snapshot`](Self::from_snapshot).
    pub fn in_memory() -> Self {
        Self { backing: Backing::Memory(Memory::default()), generation: 0 }
    }

    /// The room's directory, when it has one.
    pub fn dir(&self) -> Option<&Path> {
        match &self.backing {
            Backing::Disk(disk) => Some(&disk.dir),
            Backing::Memory(_) => None,
        }
    }

    /// A counter that moves on every write: a shell compares it with the one it last persisted.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// What the cabinet holds, when a session recorded it. A room seeded before this marker existed
    /// has none, and the external-change check is skipped instead of guessed.
    pub fn cabinet(&self) -> Option<&CabinetCopy> {
        match &self.backing {
            Backing::Disk(disk) => disk.cabinet.as_ref(),
            Backing::Memory(memory) => memory.cabinet.as_ref(),
        }
    }

    /// Record what the cabinet holds. `None` forgets it. On disk the write is atomic: a half-written
    /// marker would make the next commit compare against a value nobody agreed to.
    pub fn set_cabinet(&mut self, copy: Option<CabinetCopy>) -> Result<(), AdapterError> {
        match &mut self.backing {
            Backing::Disk(disk) => {
                let path = disk.dir.join(CABINET);
                match &copy {
                    Some(copy) => {
                        let json = serde_json::to_vec(copy).map_err(|error| AdapterError::Invalid(format!("could not encode CABINET: {error}")))?;
                        write_atomic(&path, &json).map_err(|error| io_error(&path, "write", error))?;
                    }
                    None => match fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(error) => return Err(io_error(&path, "remove", error)),
                    },
                }
                disk.cabinet = copy;
            }
            Backing::Memory(memory) => memory.cabinet = copy,
        }
        self.generation += 1;
        Ok(())
    }

    /// The version and epoch of the committed base, or `(0, 0)` before the first base is written.
    pub fn base_state(&self) -> (u64, u64) {
        let current = match &self.backing {
            Backing::Disk(disk) => disk.current,
            Backing::Memory(memory) => memory.current,
        };
        current.map_or((0, 0), |current| (current.version, current.epoch))
    }

    /// The committed base bytes, when there is a committed base.
    pub fn base(&self) -> Result<Option<Vec<u8>>, AdapterError> {
        match &self.backing {
            Backing::Disk(disk) => {
                let Some(current) = disk.current else { return Ok(None) };
                let path = base_path(&disk.dir, current.version);
                let bytes = fs::read(&path).map_err(|error| io_error(&path, "read", error))?;
                Ok(Some(bytes))
            }
            Backing::Memory(memory) => Ok(memory.base.clone()),
        }
    }

    /// Whether the base `CURRENT` names is ahead of the base `CABINET` names: a commit wrote its
    /// base and the cabinet has not taken it. This is the publication queue's restart rule.
    pub fn unpublished(&self) -> bool {
        let (version, _) = self.base_state();
        version > self.cabinet().map_or(0, |copy| copy.version)
    }

    /// Write `bytes` as the base for `version` and make it the one to load. The journal is not
    /// touched: the caller truncates it afterwards (skipping by version is enough for replay, and a
    /// crash before the truncate leaves stale records the replay skips).
    pub fn write_base(&mut self, version: u64, epoch: u64, bytes: &[u8]) -> Result<(), AdapterError> {
        let current = Current { version, epoch };
        match &mut self.backing {
            Backing::Disk(disk) => {
                let path = base_path(&disk.dir, version);
                let parent = path.parent().ok_or_else(|| AdapterError::Invalid("the base has no directory".to_owned()))?;
                fs::create_dir_all(parent).map_err(|error| io_error(parent, "create", error))?;
                write_atomic(&path, bytes).map_err(|error| io_error(&path, "write", error))?;
                let json = serde_json::to_vec(&current).map_err(|error| AdapterError::Invalid(format!("could not encode CURRENT: {error}")))?;
                let marker = disk.dir.join(CURRENT);
                write_atomic(&marker, &json).map_err(|error| io_error(&marker, "write", error))?;
                disk.current = Some(current);
                // Older bases are unreachable now. Keeping them would grow the disk by a whole PDF
                // per commit; the cabinet keeps versions on its side. A failure here costs space,
                // not correctness, so it is not fatal.
                prune_versions(&disk.dir, version);
            }
            Backing::Memory(memory) => {
                memory.current = Some(current);
                memory.base = Some(bytes.to_vec());
            }
        }
        self.generation += 1;
        Ok(())
    }

    /// Append one accepted change and sync it. The room acknowledges the change only after this
    /// returns. `ms` is the room's clock for the acceptance, stored so the idle threshold can be
    /// re-armed after a restart.
    pub fn record(&mut self, version: u64, actor: &str, change: &PdfChange, ms: u64) -> Result<(), AdapterError> {
        change.check()?;
        let record = JournalRecord { version, actor: actor.to_owned(), body: change.to_value(), ms };
        match &mut self.backing {
            Backing::Disk(disk) => {
                let mut line = serde_json::to_vec(&record).map_err(|error| AdapterError::Invalid(format!("could not encode a change: {error}")))?;
                line.push(b'\n');
                let path = disk.dir.join(JOURNAL);
                // A restart after a torn write leaves a final line with no newline. Appending after
                // it would glue the new record onto the torn one: the replay drops the tail while
                // it is last and rejects the whole journal once another record follows. Cut the
                // torn bytes off first; corruption inside the journal still stops the next open.
                repair_torn_tail(&path)?;
                // The first append creates the directory entry, and `sync_data` covers the file's
                // data only: without the directory sync a power loss could lose a change the room
                // has acknowledged.
                let created = !path.exists();
                let mut file = OpenOptions::new().create(true).append(true).open(&path).map_err(|error| io_error(&path, "open", error))?;
                file.write_all(&line).map_err(|error| io_error(&path, "append", error))?;
                file.sync_data().map_err(|error| io_error(&path, "sync", error))?;
                // Windows cannot open a directory as a file to sync it; NTFS journals the directory
                // entry itself, so the sync is a Unix matter.
                #[cfg(unix)]
                if created {
                    File::open(&disk.dir).and_then(|dir| dir.sync_all()).map_err(|error| io_error(&disk.dir, "sync", error))?;
                }
                #[cfg(not(unix))]
                let _ = created;
            }
            Backing::Memory(memory) => memory.journal.push(record),
        }
        self.generation += 1;
        Ok(())
    }

    /// Every journal record, oldest first. A torn last line is dropped: it was never acknowledged.
    /// Records are read as bytes, so a crash that tore the final record inside a multi-byte
    /// character loses that record instead of making the room unopenable.
    pub fn journal(&self) -> Result<Vec<JournalRecord>, AdapterError> {
        match &self.backing {
            Backing::Memory(memory) => Ok(memory.journal.clone()),
            Backing::Disk(disk) => read_journal(&disk.dir),
        }
    }

    /// The committed base and the typed changes after it: what a room reapplies on open. Records at
    /// or below `CURRENT` are skipped whether or not the truncate ran, so a crash on either side of
    /// the base write applies no change twice.
    pub fn replay(&self) -> Result<Replay, AdapterError> {
        let (version, epoch) = self.base_state();
        let base = self.base()?;
        let mut records = Vec::new();
        for record in self.journal()?.into_iter().filter(|record| record.version > version) {
            let change = record.change()?;
            records.push(Replayed { version: record.version, actor: record.actor, change, ms: record.ms });
        }
        Ok(Replay { base, version, epoch, records })
    }

    /// Drop the records the base at `version` already contains. Records are not edited: on disk the
    /// file is rewritten and replaced atomically.
    pub fn truncate(&mut self, version: u64) -> Result<(), AdapterError> {
        match &mut self.backing {
            Backing::Memory(memory) => memory.journal.retain(|record| record.version > version),
            Backing::Disk(disk) => {
                let kept: Vec<JournalRecord> = read_journal(&disk.dir)?.into_iter().filter(|record| record.version > version).collect();
                let mut text = Vec::new();
                for record in &kept {
                    let mut line =
                        serde_json::to_vec(record).map_err(|error| AdapterError::Invalid(format!("could not encode a change: {error}")))?;
                    line.push(b'\n');
                    text.extend_from_slice(&line);
                }
                let path = disk.dir.join(JOURNAL);
                write_atomic(&path, &text).map_err(|error| io_error(&path, "write", error))?;
            }
        }
        self.generation += 1;
        Ok(())
    }

    /// The room's state as one portable value: the committed base, the journal tail and what the
    /// cabinet holds. A page's shell stores this in IndexedDB and rebuilds the room from it on
    /// reload; the bytes travel base64 because a JSON array would multiply their size.
    pub fn snapshot(&self) -> Result<Vec<u8>, AdapterError> {
        let (version, epoch) = self.base_state();
        let base = self.base()?.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
        let snapshot = Snapshot { version, epoch, base, journal: self.journal()?, cabinet: self.cabinet().cloned() };
        serde_json::to_vec(&snapshot).map_err(|error| AdapterError::Invalid(format!("could not encode the room's snapshot: {error}")))
    }

    /// The journal records accepted after `after`, each already encoded as the line a store would
    /// hold. This is the incremental half of the page's durability (increment 1.36): a shell that
    /// already has the snapshot appends only the records a change produced, and rewrites the
    /// snapshot when the [persistence](crate::durable::RoomPersistence) decides it is due.
    pub fn journal_wire_after(&self, after: u64) -> Result<Vec<(u64, Vec<u8>)>, AdapterError> {
        let mut records = Vec::new();
        for record in self.journal()? {
            if record.version > after {
                let line =
                    serde_json::to_vec(&record).map_err(|error| AdapterError::Invalid(format!("could not encode a journal record: {error}")))?;
                records.push((record.version, line));
            }
        }
        Ok(records)
    }

    /// The version the journal ends at, or the base's when the journal is empty: the position an
    /// incremental writer has reached.
    pub fn journal_version(&self) -> Result<u64, AdapterError> {
        Ok(self.journal()?.last().map_or_else(|| self.base_state().0, |record| record.version))
    }

    /// A room rebuilt from [`snapshot`](Self::snapshot). A snapshot that names a base version but
    /// carries no bytes is refused, exactly as a broken `CURRENT` is on disk: replaying a journal
    /// over an unknown document would diverge every replica.
    pub fn from_snapshot(bytes: &[u8]) -> Result<Self, AdapterError> {
        Ok(Self { backing: Backing::Memory(memory_from_snapshot(bytes)?), generation: 0 })
    }

    /// A room rebuilt from a snapshot plus the journal lines a shell appended after it (increment
    /// 1.36). The lines are the [`journal_wire_after`](Self::journal_wire_after) records, oldest
    /// first. A line the snapshot already carries is skipped, so rewriting the same line is
    /// harmless; a line beyond the next version is refused, because a hole in the journal would
    /// silently drop an accepted edit and diverge the page from the room.
    pub fn from_snapshot_with_tail(bytes: &[u8], tail: &[Vec<u8>]) -> Result<Self, AdapterError> {
        let mut memory = memory_from_snapshot(bytes)?;
        let mut last = memory.journal.last().map_or_else(|| memory.current.map_or(0, |current| current.version), |record| record.version);
        for line in tail {
            let record: JournalRecord = serde_json::from_slice(line)
                .map_err(|error| AdapterError::Invalid(format!("a journal line after the snapshot is invalid: {error}")))?;
            if record.version <= last {
                continue;
            }
            if record.version != last + 1 {
                return Err(AdapterError::Invalid(format!("the journal after the snapshot jumps from version {last} to {}", record.version)));
            }
            record.change()?;
            last = record.version;
            memory.journal.push(record);
        }
        Ok(Self { backing: Backing::Memory(memory), generation: 0 })
    }
}

/// The in-memory state a snapshot describes. Shared by [`Store::from_snapshot`] and
/// [`Store::from_snapshot_with_tail`], so both refuse the same broken values.
fn memory_from_snapshot(bytes: &[u8]) -> Result<Memory, AdapterError> {
    let snapshot: Snapshot =
        serde_json::from_slice(bytes).map_err(|error| AdapterError::Invalid(format!("the room's snapshot is not valid JSON: {error}")))?;
    let base = snapshot
        .base
        .as_deref()
        .map(|text| base64::engine::general_purpose::STANDARD.decode(text))
        .transpose()
        .map_err(|error| AdapterError::Invalid(format!("the room's snapshot holds a base that is not base64: {error}")))?;
    if base.is_none() && (snapshot.version != 0 || snapshot.epoch != 0) {
        return Err(AdapterError::Invalid(format!("the room's snapshot names version {} but carries no base", snapshot.version)));
    }
    let current = base.as_ref().map(|_| Current { version: snapshot.version, epoch: snapshot.epoch });
    Ok(Memory { current, cabinet: snapshot.cabinet, base, journal: snapshot.journal })
}

/// The portable form of [`Store::snapshot`]. Every field is optional so a future writer can extend
/// it without refusing the old snapshots a page already has in its browser store.
#[derive(Debug, Serialize, Deserialize)]
struct Snapshot {
    #[serde(default)]
    version: u64,
    #[serde(default)]
    epoch: u64,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    journal: Vec<JournalRecord>,
    #[serde(default)]
    cabinet: Option<CabinetCopy>,
}

/// Read a room directory's journal, oldest first. A torn last line is dropped: it was never
/// acknowledged. Records are read as bytes, so a crash that tore the final record inside a
/// multi-byte character loses that record instead of making the room unopenable.
fn read_journal(dir: &Path) -> Result<Vec<JournalRecord>, AdapterError> {
    let path = dir.join(JOURNAL);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(&path, "read", error)),
    };
    let lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').filter(|line| !line.iter().all(u8::is_ascii_whitespace)).collect();
    let last = lines.len().saturating_sub(1);
    let mut records = Vec::with_capacity(lines.len());
    for (index, line) in lines.into_iter().enumerate() {
        let parsed = match std::str::from_utf8(line) {
            Ok(line) => serde_json::from_str::<JournalRecord>(line).map_err(|error| format!("is corrupt: {error}")),
            Err(error) => Err(format!("is not UTF-8: {error}")),
        };
        match parsed {
            Ok(record) => records.push(record),
            // Only the final line may be torn: the client was never told about it.
            Err(_) if index == last => break,
            Err(message) => {
                return Err(AdapterError::Invalid(format!("{} line {} {message}", path.display(), index + 1)));
            }
        }
    }
    Ok(records)
}

/// Cut an incomplete final record off the journal, so the next append starts on a line boundary.
/// A file that ends in a newline (or does not exist) is untouched; a complete but invalid line is
/// still handled by [`Store::journal`], which refuses it.
fn repair_torn_tail(path: &Path) -> Result<(), AdapterError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(path, "read", error)),
    };
    if bytes.is_empty() || bytes.ends_with(b"\n") {
        return Ok(());
    }
    let keep = bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |index| index + 1);
    let file = OpenOptions::new().write(true).open(path).map_err(|error| io_error(path, "open", error))?;
    file.set_len(keep as u64).map_err(|error| io_error(path, "truncate", error))?;
    file.sync_data().map_err(|error| io_error(path, "sync", error))?;
    Ok(())
}

fn base_path(dir: &Path, version: u64) -> PathBuf {
    dir.join("versions").join(version.to_string()).join("file.pdf")
}

/// Remove base directories older than `version` (best effort).
fn prune_versions(dir: &Path, version: u64) {
    let Ok(entries) = fs::read_dir(dir.join("versions")) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(older) = name.to_str().and_then(|name| name.parse::<u64>().ok()) else { continue };
        if older < version {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Read the recorded cabinet marker. A missing file means none; a file that exists but cannot be
/// parsed is an error, not a silent `None`.
fn read_cabinet(dir: &Path) -> Result<Option<CabinetCopy>, AdapterError> {
    let path = dir.join(CABINET);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(&path, "read", error)),
    };
    let copy = serde_json::from_str::<CabinetCopy>(&text)
        .map_err(|error| AdapterError::Invalid(format!("{} is not a valid CABINET file: {error}", path.display())))?;
    if copy.etag.trim().is_empty() {
        return Err(AdapterError::Invalid(format!("{} has an empty etag", path.display())));
    }
    Ok(Some(copy))
}

/// Write and replace a file atomically: a temporary sibling, then a rename, then the directory
/// sync that makes the rename survive a crash.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&temporary, path)?;
    if let Some(dir) = path.parent()
        && let Ok(handle) = File::open(dir)
    {
        let _ = handle.sync_all();
    }
    Ok(())
}

fn io_error(path: &Path, action: &str, error: std::io::Error) -> AdapterError {
    AdapterError::Invalid(format!("could not {action} {}: {error}", path.display()))
}

/// A room directory for a test, removed first so a rerun starts clean.
#[cfg(test)]
pub(crate) fn scratch_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("pdfcraft-collab-store-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    path
}
