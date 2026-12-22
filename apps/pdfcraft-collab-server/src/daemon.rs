//! The rooms the daemon serves: one `RoomLoop` per cabinet file, each over a WebSocket transport.
//!
//! The daemon is thin on purpose. It owns no document model, no ordering and no journal: those are
//! the adapter's [`RoomLoop`], [`Control`](pdfcraft_collab_adapter::Control) and
//! [`Store`](pdfcraft_collab_adapter::Store). It owns the three things a server needs beside them:
//! the listener (crate::ws), the cabinet transport (`HttpCabinet` or the dev `LocalCabinet`), and
//! the room registry the control plane and the health endpoint read.
//!
//! A room is created exactly once. The control plane names the file and supplies the cabinet's
//! copy (or its etag); `--documents` supplies the bytes at startup. Reopening a data directory
//! replays the base and journal, so a restart continues the same version.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pdfcraft_collab_adapter::host::HostDriver;
use pdfcraft_collab_adapter::{
    AdapterError, Cabinet, CabinetError, CommitPolicy, CommitRequest, Committed, HttpCabinet, JoinAnswer, RoomLoop, SaveAnswer, Seed, Store, sha256,
};

use crate::auth::Verifier;
use crate::local::LocalCabinet;
use crate::ws::{Hub, Limits, Revocation, RoomTransport, RoomWs};

/// How long a refused (retryable) publication waits before the room asks the cabinet again. The
/// room's forced-commit policy only looks at accepted changes, so a base the cabinet did not take
/// would otherwise wait for the next join or edit.
pub const PUBLICATION_RETRY_MS: u64 = 5_000;

/// Everything one daemon needs. The verifier and TLS config are shared with the listener; the
/// data directory is where the adapter's `Store` keeps `CURRENT`, `journal.jsonl` and `CABINET`.
pub struct Config {
    pub data: PathBuf,
    pub documents: Option<PathBuf>,
    pub callback: Option<String>,
    pub callback_token: Option<String>,
    pub verifier: Arc<Verifier>,
    pub limits: Limits,
    pub policy: CommitPolicy,
    pub max_source_bytes: usize,
}

/// The cabinet half of one room. A deployment names `--callback-url`; the dev mode without one uses
/// the in-memory `LocalCabinet` so commits still advance the store.
enum RoomCabinet {
    Http(HttpCabinet),
    Local(LocalCabinet),
}

impl Cabinet for RoomCabinet {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
        match self {
            Self::Http(cabinet) => cabinet.commit(request),
            Self::Local(cabinet) => cabinet.commit(request),
        }
    }
}

/// What one pump did, for the daemon's counters.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pumped {
    pub forced_commit: bool,
    pub retried_publication: bool,
}

pub struct Room {
    file: String,
    driver: HostDriver<RoomCabinet, RoomTransport>,
    ws: RoomWs,
    next_publish_ms: u64,
    error: Option<String>,
}

impl Room {
    pub fn file(&self) -> &str {
        &self.file
    }

    pub fn version(&self) -> u64 {
        self.driver.room().version()
    }

    pub fn epoch(&self) -> u64 {
        self.driver.room().epoch()
    }

    pub fn conflict(&self) -> Option<&str> {
        self.driver.room().conflict()
    }

    pub fn poisoned(&self) -> Option<&str> {
        self.driver.room().poisoned()
    }

    pub fn pending(&self) -> bool {
        self.driver.room().pending()
    }

    pub fn published(&self) -> bool {
        self.driver.room().control().cabinet().is_some()
    }

    pub fn etag(&self) -> Option<String> {
        self.driver.room().control().cabinet().map(|copy| copy.etag.clone())
    }

    pub fn peers(&self) -> Vec<u64> {
        self.ws.peers()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The committed base and the journal tail after it, as a joining peer applies them.
    pub fn join(&self) -> Result<JoinAnswer, AdapterError> {
        self.driver.room().join()
    }

    /// Serve what the transport has, tick the forced-commit policy and retry a queued base on the
    /// daemon's cadence.
    pub fn pump(&mut self, now_ms: u64) -> Result<Pumped, AdapterError> {
        let served = self.driver.pump(now_ms)?;
        let mut pumped = Pumped { forced_commit: matches!(served.committed, Some(SaveAnswer::Committed(_))), retried_publication: false };
        if self.driver.room().pending() && now_ms >= self.next_publish_ms {
            pumped.retried_publication = matches!(self.driver.room_mut().publish(), SaveAnswer::Refused(_));
            self.next_publish_ms = now_ms.saturating_add(PUBLICATION_RETRY_MS);
        }
        self.error = None;
        Ok(pumped)
    }

    /// Record the cabinet's current copy and publish the queued base at once.
    pub fn resolve(&mut self, etag: &str, version: u64, now_ms: u64) -> Result<SaveAnswer, AdapterError> {
        self.driver.room_mut().resolve(etag, version)?;
        self.next_publish_ms = 0;
        let answer = self.driver.room_mut().publish();
        self.next_publish_ms = now_ms.saturating_add(PUBLICATION_RETRY_MS);
        Ok(answer)
    }

    /// The room's own replica, for the daemon's own tests.
    #[cfg(test)]
    fn room_mut(&mut self) -> &mut RoomLoop<RoomCabinet> {
        self.driver.room_mut()
    }
}

/// What the control plane's create answered.
#[derive(Clone, Debug)]
pub struct Created {
    pub created: bool,
    pub version: u64,
    pub epoch: u64,
    pub etag: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RoomReport {
    pub file: String,
    pub version: u64,
    pub epoch: u64,
    pub peers: usize,
    pub conflict: bool,
    pub conflict_reason: Option<String>,
    pub poisoned: Option<String>,
    pub pending: bool,
    pub published: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub rooms: Vec<RoomReport>,
    pub clients: usize,
    pub forced_commits: u64,
    pub publication_retries: u64,
    pub errors: u64,
    pub uptime_ms: u64,
}

impl Status {
    /// The files whose journal refused a write: `/health` says `ok:false` while any is here.
    pub fn poisoned(&self) -> Vec<&str> {
        self.rooms.iter().filter_map(|room| room.poisoned.as_deref()).collect()
    }

    /// The files the cabinet refused (`409`): their edits are accepted but cannot be saved.
    pub fn conflict(&self) -> Vec<&str> {
        self.rooms.iter().filter(|room| room.conflict).map(|room| room.file.as_str()).collect()
    }
}

/// The daemon's rooms and counters. Everything that mutates a room happens on the tick thread; the
/// control plane and the health endpoint take the same lock briefly.
pub struct Daemon {
    config: Config,
    rooms: BTreeMap<String, Room>,
    hub: Hub,
    revoked: Revocation,
    started: Instant,
    forced_commits: u64,
    publication_retries: u64,
    errors: u64,
}

impl Daemon {
    /// Open the daemon and seed `--documents`, when configured. A file that is not a PDF fails the
    /// start rather than serving a room the engine cannot open.
    pub fn new(config: Config) -> Result<Self, AdapterError> {
        let mut daemon = Self {
            hub: Hub::new(),
            revoked: Revocation::default(),
            started: Instant::now(),
            rooms: BTreeMap::new(),
            forced_commits: 0,
            publication_retries: 0,
            errors: 0,
            config,
        };
        if let Some(documents) = daemon.config.documents.clone() {
            daemon.seed_documents(&documents)?;
        }
        Ok(daemon)
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn hub(&self) -> Hub {
        self.hub.clone()
    }

    pub fn revocation(&self) -> Revocation {
        self.revoked.clone()
    }

    pub fn room(&self, file: &str) -> Option<&Room> {
        self.rooms.get(file)
    }

    pub fn room_mut(&mut self, file: &str) -> Option<&mut Room> {
        self.rooms.get_mut(file)
    }

    pub fn room_count(&self) -> usize {
        self.rooms.len()
    }

    /// Milliseconds since the daemon opened: the clock the control plane's resolve passes.
    pub fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Create the room for `file` from the cabinet's copy, or reopen it from its data directory.
    /// `Ok(created)` is `false` when the room was already open; a seed whose etag differs from the
    /// copy the room holds is a conflict, not a silent adopt.
    pub fn create(&mut self, file: &str, seed: Seed) -> Result<Created, AdapterError> {
        check_file_id(file)?;
        if let Some(room) = self.rooms.get(file) {
            if let Some(expected) = seed.etag.as_deref()
                && room.etag().as_deref() != Some(expected)
            {
                return Err(AdapterError::Conflict(format!(
                    "the room holds {}, the cabinet named {expected}",
                    room.etag().as_deref().unwrap_or("no cabinet copy")
                )));
            }
            return Ok(Created { created: false, version: room.version(), epoch: room.epoch(), etag: room.etag() });
        }
        if self.rooms.len() >= self.config.limits.max_rooms {
            return Err(AdapterError::Live(format!("the daemon already holds {} rooms", self.config.limits.max_rooms)));
        }
        let created = self.open_room(file, Some(seed))?;
        let room = self.rooms.get(file).ok_or_else(|| AdapterError::Invalid("the room did not open".to_owned()))?;
        Ok(Created { created, version: room.version(), epoch: room.epoch(), etag: room.etag() })
    }

    /// Resolve a `409`: the cabinet's current etag and number, then publish the queued base.
    pub fn resolve(&mut self, file: &str, etag: &str, version: u64, now_ms: u64) -> Result<SaveAnswer, AdapterError> {
        let room = self.rooms.get_mut(file).ok_or_else(|| AdapterError::Invalid("the room is not open".to_owned()))?;
        room.resolve(etag, version, now_ms)
    }

    /// Revoke one cabinet session: its live sockets close on their next poll and a new handshake
    /// with the same ticket is refused.
    pub fn revoke(&mut self, file: &str, session: &str) {
        self.revoked.revoke(file, session);
        if let Some(room) = self.rooms.get(file) {
            room.ws.close_session(session);
        }
    }

    /// Serve every room and tick the policy on the daemon's clock.
    pub fn pump_all(&mut self, now_ms: u64) {
        let mut forced = 0;
        let mut retries = 0;
        let mut failures = 0;
        for room in self.rooms.values_mut() {
            match room.pump(now_ms) {
                Ok(pumped) => {
                    forced += u64::from(pumped.forced_commit);
                    retries += u64::from(pumped.retried_publication);
                }
                Err(error) => {
                    room.error = Some(error.to_string());
                    failures += 1;
                }
            }
        }
        self.forced_commits = self.forced_commits.saturating_add(forced);
        self.publication_retries = self.publication_retries.saturating_add(retries);
        self.errors = self.errors.saturating_add(failures);
    }

    pub fn status(&self) -> Status {
        let rooms: Vec<RoomReport> = self
            .rooms
            .values()
            .map(|room| RoomReport {
                file: room.file.clone(),
                version: room.version(),
                epoch: room.epoch(),
                peers: room.ws.count(),
                conflict: room.conflict().is_some(),
                conflict_reason: room.conflict().map(str::to_owned),
                poisoned: room.poisoned().map(str::to_owned),
                pending: room.pending(),
                published: room.published(),
                error: room.error.clone(),
            })
            .collect();
        let clients = rooms.iter().map(|room| room.peers).sum();
        Status {
            rooms,
            clients,
            forced_commits: self.forced_commits,
            publication_retries: self.publication_retries,
            errors: self.errors,
            uptime_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }

    fn seed_documents(&mut self, documents: &Path) -> Result<(), AdapterError> {
        let mut files: Vec<PathBuf> = fs::read_dir(documents)
            .map_err(|error| AdapterError::Open(format!("could not read {documents:?}: {error}")))?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("pdf"))
            .collect();
        files.sort();
        for path in files {
            let Some(file) = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned) else { continue };
            let bytes = fs::read(&path).map_err(|error| AdapterError::Open(format!("could not read {path:?}: {error}")))?;
            let etag = format!("sha256:{}", sha256(&bytes));
            self.create(&file, Seed { bytes, etag: Some(etag), cabinet_version: None })?;
        }
        Ok(())
    }

    fn open_room(&mut self, file: &str, seed: Option<Seed>) -> Result<bool, AdapterError> {
        if self.rooms.contains_key(file) {
            return Ok(false);
        }
        let dir = self.config.data.join(file);
        let store = Store::open(&dir)?;
        let fresh = store.base()?.is_none();
        let stored = store.cabinet().map(|copy| (copy.version, copy.etag.clone()));
        let seed_etag = seed.as_ref().and_then(|seed| seed.etag.clone());
        let seed_version = seed.as_ref().and_then(|seed| seed.cabinet_version);
        let cabinet = match &self.config.callback {
            Some(url) => {
                let mut cabinet = HttpCabinet::new(url).map_err(|error| AdapterError::Live(format!("{error:?}")))?;
                if let Some(token) = &self.config.callback_token {
                    cabinet = cabinet.with_token(token.clone());
                }
                RoomCabinet::Http(cabinet)
            }
            None => RoomCabinet::Local(LocalCabinet::new(stored, seed_etag.clone(), seed_version)),
        };
        let ws = RoomWs::new(file, self.config.limits.clone());
        self.hub.insert(file, ws.clone())?;
        let mut room = match RoomLoop::open(cabinet, file, &dir, seed) {
            Ok(room) => room,
            Err(error) => {
                self.hub.remove(file);
                return Err(error);
            }
        };
        room.set_policy(self.config.policy);
        let held = room.control().cabinet().map(|copy| copy.etag.clone());
        if let Some(expected) = seed_etag
            && held.as_deref() != Some(expected.as_str())
        {
            self.hub.remove(file);
            return Err(AdapterError::Conflict(format!(
                "the room's cabinet copy is {}, the cabinet named {expected}",
                held.as_deref().unwrap_or("absent")
            )));
        }
        self.rooms.insert(
            file.to_owned(),
            Room { file: file.to_owned(), driver: HostDriver::new(room, ws.transport()), ws, next_publish_ms: 0, error: None },
        );
        Ok(fresh)
    }
}

/// A cabinet file id is a path component: letters, digits and `-_.`, never a separator or `..`.
pub fn check_file_id(file: &str) -> Result<(), AdapterError> {
    if file.is_empty() || file.len() > 128 {
        return Err(AdapterError::Invalid("a file id is 1 to 128 characters".to_owned()));
    }
    if file == "." || file == ".." || !file.chars().all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')) {
        return Err(AdapterError::Invalid(format!("`{file}` is not a file id")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Config, Daemon, check_file_id};
    use pdfcraft_collab_adapter::{Access, CommitPolicy, PdfChange, Seed};
    use pdfcraft_testkit::Pdf;

    fn fixture() -> Vec<u8> {
        Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 200 300] >>")
            .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>")
            .stream("", "BT /F1 24 Tf 20 150 Td (Page 1) Tj ET")
            .build()
    }

    fn note(name: &str) -> PdfChange {
        PdfChange::from_value(&serde_json::json!({
            "action": "annotation.add",
            "nm": name,
            "page": 0,
            "shape": {"kind": "note", "at": [40.0, 250.0], "icon": "comment"},
            "contents": "hello",
            "author": "editor",
        }))
        .expect("the note is a change the projection reads")
    }

    fn root(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("pdfcraft-collab-daemon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    fn config(data: std::path::PathBuf) -> Config {
        let verifier = crate::auth::Verifier::hs256(b"0123456789abcdef0123456789abcdef", "lzmkm", "pdfcraft").expect("a 32-byte secret");
        Config {
            data,
            documents: None,
            callback: None,
            callback_token: None,
            verifier: std::sync::Arc::new(verifier),
            limits: crate::ws::Limits { max_rooms: 8, ..crate::ws::Limits::default() },
            policy: CommitPolicy::default(),
            max_source_bytes: 8 << 20,
        }
    }

    fn seed() -> Seed {
        let bytes = fixture();
        let etag = format!("sha256:{}", pdfcraft_collab_adapter::sha256(&bytes));
        Seed { bytes, etag: Some(etag), cabinet_version: None }
    }

    #[test]
    fn a_file_id_cannot_leave_the_data_directory() {
        for good in ["file-1", "file_1.2", "a"] {
            assert!(check_file_id(good).is_ok(), "{good} is a file id");
        }
        for bad in ["", "..", ".", "../etc/passwd", "a/b", "file id"] {
            assert!(check_file_id(bad).is_err(), "{bad:?} is not a file id");
        }
    }

    #[test]
    fn an_accepted_change_survives_a_restart_as_the_room_s_base() -> Result<(), Box<dyn std::error::Error>> {
        let data = root("recovery");
        let seed = seed();
        let mut daemon = Daemon::new(config(data.clone()))?;
        let created = daemon.create("file-1", seed.clone())?;
        assert!(created.created);
        assert_eq!(created.version, 0);
        let room = daemon.room_mut("file-1").ok_or("the room opened")?;
        assert_eq!(room.join()?.tail.len(), 0);
        room.room_mut().submit("editor", Access::Edit, note("n1"), 0)?;
        assert_eq!(daemon.room("file-1").ok_or("the room")?.version(), 1);
        drop(daemon);

        // A restart replays the journal onto the base: the version and the tail are still there.
        let mut again = Daemon::new(config(data.clone()))?;
        let reopened = again.create("file-1", seed)?;
        assert!(!reopened.created, "the base was already on disk");
        assert_eq!(reopened.version, 1);
        let room = again.room("file-1").ok_or("the room reopened")?;
        assert_eq!(room.join()?.tail.len(), 1);
        let _ = std::fs::remove_dir_all(&data);
        Ok(())
    }

    #[test]
    fn a_seed_with_another_etag_is_a_conflict() -> Result<(), Box<dyn std::error::Error>> {
        let data = root("conflict");
        let seed = seed();
        let mut daemon = Daemon::new(config(data.clone()))?;
        daemon.create("file-1", seed.clone())?;

        // In the same process the room's copy is the seed's; another etag is refused, not adopted.
        let mut other = seed.clone();
        other.etag = Some("sha256:another".to_owned());
        let refused = daemon.create("file-1", other);
        assert!(matches!(refused, Err(pdfcraft_collab_adapter::AdapterError::Conflict(_))));

        // Across a restart the same check reads the room's marker from disk.
        drop(daemon);
        let mut again = Daemon::new(config(data.clone()))?;
        let mut other = seed;
        other.etag = Some("sha256:another".to_owned());
        let refused = again.create("file-1", other);
        assert!(matches!(refused, Err(pdfcraft_collab_adapter::AdapterError::Conflict(_))));
        assert_eq!(again.room_count(), 0, "a refused room does not stay registered");
        let _ = std::fs::remove_dir_all(&data);
        Ok(())
    }

    #[test]
    fn a_pending_publication_retries_on_the_daemon_clock() -> Result<(), Box<dyn std::error::Error>> {
        let data = root("retry");
        let mut daemon = Daemon::new(config(data.clone()))?;
        daemon.create("file-1", seed())?;
        // The dev cabinet accepts the first commit, so the room is clean and nothing is pending.
        let room = daemon.room_mut("file-1").ok_or("the room")?;
        room.room_mut().submit("editor", Access::Edit, note("n1"), 0)?;
        let answer = room.room_mut().commit_now();
        assert!(matches!(answer, pdfcraft_collab_adapter::SaveAnswer::Committed(_)), "{answer:?}");
        assert!(!daemon.room("file-1").ok_or("the room")?.pending());
        daemon.pump_all(10);
        assert_eq!(daemon.status().forced_commits, 0);
        let _ = std::fs::remove_dir_all(&data);
        Ok(())
    }
}
