//! The cabinet's commit: a room's base becomes the cabinet's next version.
//!
//! The cabinet contract is PdfCraft's own (`INTEGRATION.md` §6, `adapters.md` §5): a commit carries
//! the room's bytes and the etag of the copy it replaces, the cabinet answers `committed
//! {version, etag}`, a stale etag is a `409`, and the callback body is
//! `{fileId, bytes(base64), sha256, version, expectedVersion}`. The idempotency key is
//! `fileId:version:sha256`, so a publication replayed after a restart is one version, not two.
//!
//! This module is the app-side half: [`CommitRequest`] builds the callback body, [`Cabinet`] is the
//! transport the app plugs in (plain `http://` today, `craft-cloud` later), and [`CabinetLink`]
//! holds the etag the cabinet has for one file and advances it only when the cabinet accepts a
//! commit. [`SessionSave`] is how the app's Save calls the link: the caller owns it mutably (the
//! short commit lock) and it keeps a retryable failure queued (the publication queue). A refused
//! commit leaves the link untouched, which is the room's "stays dirty" and the interface's save
//! answer.

use std::collections::VecDeque;

use base64::Engine as _;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::apply::{AdapterError, PdfAdapter};

/// The SHA-256 of the commit's bytes, lowercase hex: the callback's `sha256` and half the
/// idempotency key.
pub fn sha256(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push(DIGITS[usize::from(byte >> 4)] as char);
        hex.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    hex
}

/// What the cabinet holds after it accepted a commit: the version it numbered and the etag of the
/// bytes it now has. A later commit must name that etag as its `expectedVersion`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    pub version: u64,
    pub etag: String,
}

/// One commit as the cabinet receives it: the bytes, their hash, the room's version and the etag of
/// the copy the commit replaces. The first commit of a file has no `expected`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRequest {
    pub file: String,
    pub version: u64,
    pub expected: Option<String>,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

impl CommitRequest {
    /// A commit of `bytes` as the room's `version`, replacing the copy with `expected`.
    pub fn new(file: impl Into<String>, version: u64, expected: Option<String>, bytes: Vec<u8>) -> Self {
        let sha256 = sha256(&bytes);
        Self { file: file.into(), version, expected, sha256, bytes }
    }

    /// `fileId:version:sha256`: the cabinet sees one version when the queue replays a commit.
    pub fn idempotency_key(&self) -> String {
        format!("{}:{}:{}", self.file, self.version, self.sha256)
    }

    /// The callback the cabinet receives:
    /// `{fileId, bytes(base64), sha256, version, expectedVersion}`. `expectedVersion` is the etag
    /// of the copy this commit replaces and is absent on a file's first commit.
    pub fn callback(&self) -> Value {
        let mut body = Map::new();
        body.insert("fileId".to_owned(), Value::String(self.file.clone()));
        body.insert("bytes".to_owned(), Value::String(base64::engine::general_purpose::STANDARD.encode(&self.bytes)));
        body.insert("sha256".to_owned(), Value::String(self.sha256.clone()));
        body.insert("version".to_owned(), Value::from(self.version));
        if let Some(expected) = &self.expected {
            body.insert("expectedVersion".to_owned(), Value::String(expected.clone()));
        }
        Value::Object(body)
    }
}

/// Why the cabinet did not accept a commit. A refusal never loses the room's base: the caller keeps
/// it and the publication queue retries the same idempotency key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CabinetError {
    /// The cabinet holds another etag: the contract's `409`. The room is flagged, its edits keep
    /// arriving, and the cabinet's copy has to be resolved before the base is published again.
    Stale { expected: Option<String>, actual: String },
    /// The caller's ticket may not commit this file: the cabinet's `403`. The room is flagged like
    /// a refusal, and a viewer's Save says why instead of retrying.
    Forbidden,
    /// The transport took the request and has not answered yet (a page's `fetch`, increment 1.34).
    /// Not a failure: the base stays queued and the next ask returns the answer.
    InFlight,
    /// The cabinet could not be reached or answered outside the contract; the queue retries.
    Unavailable(String),
}

impl CabinetError {
    /// The HTTP status the contract gives this answer: a stale etag is `409`, a refused ticket is
    /// `403`, an unreachable cabinet is not a conflict and is retried, and an answer still in
    /// flight has none of its own (`202`, the request was taken).
    pub const fn status(&self) -> u16 {
        match self {
            Self::Stale { .. } => 409,
            Self::Forbidden => 403,
            Self::InFlight => 202,
            Self::Unavailable(_) => 502,
        }
    }
}

/// The transport the interface plugs in: the cabinet's `commit` endpoint. The implementation owns
/// URLs, timeouts and bodies; the adapter owns the payload and the version/etag state.
pub trait Cabinet {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError>;
}

/// A boxed cabinet is a cabinet, so an app that picks its transport at run time (a test's double,
/// the browser's host bridge, `craft-cloud` later) hands the link one value.
impl Cabinet for Box<dyn Cabinet> {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
        (**self).commit(request)
    }
}

/// The app's link to the cabinet for one file: the version and etag the cabinet has, and the last
/// commit it accepted. Only an accepted commit advances either, so a refused one is exactly the
/// room staying dirty.
pub struct CabinetLink<C> {
    cabinet: C,
    file: String,
    version: u64,
    expected: Option<String>,
    last: Option<Committed>,
}

impl<C: Cabinet> CabinetLink<C> {
    /// A link to a file the cabinet does not hold yet: its first commit has no `expectedVersion`.
    pub fn new(cabinet: C, file: impl Into<String>) -> Self {
        Self { cabinet, file: file.into(), version: 0, expected: None, last: None }
    }

    /// A link to a file the cabinet already holds at `version` with `etag` (a rejoin, or a restart
    /// that read `CABINET`).
    pub fn from_copy(cabinet: C, file: impl Into<String>, version: u64, etag: impl Into<String>) -> Self {
        Self { cabinet, file: file.into(), version, expected: Some(etag.into()), last: None }
    }

    /// The file this link commits, as the room was opened with it.
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The version the cabinet has for the file; the next commit is `version + 1`.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The etag the next commit must name as `expectedVersion`; `None` before the first commit.
    pub fn expected(&self) -> Option<&str> {
        self.expected.as_deref()
    }

    /// The last commit the cabinet accepted, if this link made one.
    pub fn last(&self) -> Option<&Committed> {
        self.last.as_ref()
    }

    /// Name the etag the next commit replaces, without a commit: an operator's resolution names the
    /// copy the cabinet holds now, and the room publishes over it.
    pub fn expects(&mut self, etag: Option<String>) {
        self.expected = etag;
    }

    /// Publish the room's base as its next version. On `committed` the link advances; a stale etag
    /// is [`AdapterError::Conflict`] (the cabinet's `409`) and the link keeps the old version and
    /// etag, so the room keeps its base and the conflict is shown, not swallowed.
    pub fn commit(&mut self, bytes: Vec<u8>) -> Result<Committed, AdapterError> {
        self.commit_at(self.version + 1, bytes)
    }

    /// Publish `bytes` as the file's version `version`, replacing the copy whose etag the link
    /// holds. The control plane names the room's committed base instead of a draft number, so the
    /// idempotency key of a republished base is the one the interrupted attempt would have sent.
    pub fn commit_at(&mut self, version: u64, bytes: Vec<u8>) -> Result<Committed, AdapterError> {
        let request = CommitRequest::new(self.file.clone(), version, self.expected.clone(), bytes);
        let committed = self.cabinet.commit(&request).map_err(|error| match error {
            CabinetError::Stale { expected, actual } => AdapterError::Conflict(format!(
                "the cabinet holds the etag {actual}; this commit expected {} (409)",
                expected.as_deref().unwrap_or("no copy")
            )),
            CabinetError::Unavailable(reason) => AdapterError::Live(format!("the cabinet could not take the commit: {reason}")),
            // A page's `fetch` answers on a later frame (increment 1.34): the base stays queued and
            // the next retry reads the answer, so this is not a refusal and does not move the link.
            CabinetError::InFlight => AdapterError::Pending,
            // The cabinet refused the ticket (`403`): a viewer may not commit this file.
            CabinetError::Forbidden => AdapterError::Forbidden,
        })?;
        self.version = committed.version;
        self.expected = Some(committed.etag.clone());
        self.last = Some(committed.clone());
        Ok(committed)
    }
}

/// What one Save got from the cabinet.
#[derive(Clone, Debug)]
pub enum SaveAnswer {
    /// The cabinet took the base: the link advanced and the room is clean at this version.
    Committed(Committed),
    /// The cabinet refused the base, so the room stays dirty. A stale etag is
    /// [`AdapterError::Conflict`] (the `409`, the save conflict the interface shows); an
    /// unreachable cabinet is [`AdapterError::Live`] and the base stays queued for a retry.
    Refused(AdapterError),
    /// The transport took the base and has not answered yet (a page's `fetch`, increment 1.34).
    /// Nothing failed: the base stays queued and the next retry reads the cabinet's answer.
    Pending,
    /// Nothing was waiting to be published.
    Idle,
}

/// The room's replica as a commit writes it. `PdfAdapter::save` is already the base every
/// participant applied, so a hosted Save publishes that instead of the window's own build once
/// the app's edit path joins the session. A document with no joined replica attaches none and
/// keeps the ordinary build (increment 1.13).
pub trait RoomBase {
    /// The room's bytes: what the cabinet's next version holds.
    fn base(&self) -> Result<Vec<u8>, AdapterError>;
}

impl RoomBase for PdfAdapter {
    fn base(&self) -> Result<Vec<u8>, AdapterError> {
        self.save()
    }
}

/// A hosted session's Save: the link, the base the cabinet has not taken yet, and the last `409`.
///
/// This is the caller's half of §5 as the app uses it. It is `&mut`, so one caller publishes a
/// file's base at a time (the short commit lock); a retryable failure keeps its base in a
/// [`VecDeque`] (the publication queue), which [`retry`](Self::retry) drains — the same bytes, so
/// the cabinet sees one version when an answer was lost. A later Save while one is unanswered is
/// queued behind it, and a `409` empties the queue: retrying the same `expectedVersion` cannot
/// succeed until the operator resolves the cabinet's copy, so the room stays dirty and the
/// conflict is what the caller shows.
pub struct SessionSave<C> {
    link: CabinetLink<C>,
    /// Bases the cabinet has not accepted, oldest first: at most the unanswered one and the
    /// newest a later Save put behind it.
    queue: VecDeque<Vec<u8>>,
    /// The last `409`, as the interface shows it; cleared by an accepted commit.
    conflict: Option<String>,
}

impl<C: Cabinet> SessionSave<C> {
    /// A link to a file the cabinet does not hold yet.
    pub fn new(cabinet: C, file: impl Into<String>) -> Self {
        Self { link: CabinetLink::new(cabinet, file), queue: VecDeque::new(), conflict: None }
    }

    /// A link to a file the cabinet already holds: a rejoin, or a restart that read `CABINET`
    /// (the copy whose etag the next commit replaces).
    pub fn from_copy(cabinet: C, file: impl Into<String>, version: u64, etag: impl Into<String>) -> Self {
        Self { link: CabinetLink::from_copy(cabinet, file, version, etag), queue: VecDeque::new(), conflict: None }
    }

    /// The version the cabinet has for the file; the next commit is `version + 1`.
    pub fn version(&self) -> u64 {
        self.link.version()
    }

    /// The etag the next commit must name as `expectedVersion`; `None` before the first commit.
    pub fn expected(&self) -> Option<&str> {
        self.link.expected()
    }

    /// The last commit the cabinet accepted, if this caller published one.
    pub fn last(&self) -> Option<&Committed> {
        self.link.last()
    }

    /// Whether a base is waiting for the cabinet (a retryable failure; a later Save may have put a
    /// newer base behind it).
    pub fn pending(&self) -> bool {
        !self.queue.is_empty()
    }

    /// The last refused `409`, as the interface shows it: the room is dirty until the operator
    /// resolves the cabinet's copy.
    pub fn conflict(&self) -> Option<&str> {
        self.conflict.as_deref()
    }

    /// Publish `bytes` as the file's next version. A base already queued is answered first, so a
    /// newer Save never overtakes the one whose answer was lost; the newest base waits behind it.
    pub fn save(&mut self, bytes: Vec<u8>) -> SaveAnswer {
        self.queue.push_back(bytes);
        while self.queue.len() > 2 {
            // Keep the unanswered base and the newest one: the middle is superseded by the tail.
            let _ = self.queue.remove(1);
        }
        self.flush()
    }

    /// Publish what a failed Save left queued, without a new base. `Idle` when nothing waited.
    pub fn retry(&mut self) -> SaveAnswer {
        self.flush()
    }

    /// Publish the room's replica rather than the window's build: `room.base()` is
    /// `PdfAdapter::save`, the bytes every participant applied. A replica that cannot write its
    /// bytes is a `Refused` answer, never a silent fallback to the window's copy.
    pub fn save_room(&mut self, room: &dyn RoomBase) -> SaveAnswer {
        match room.base() {
            Ok(bytes) => self.save(bytes),
            Err(error) => SaveAnswer::Refused(error),
        }
    }

    fn flush(&mut self) -> SaveAnswer {
        let Some(bytes) = self.queue.front().cloned() else { return SaveAnswer::Idle };
        match self.link.commit(bytes) {
            Ok(committed) => {
                self.queue.pop_front();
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
            // The cabinet refused the ticket (`403`): the same ticket cannot succeed either, so the
            // queue is emptied and the refusal is what the caller shows. It is not a `409`, so the
            // conflict surface stays clear.
            Err(error @ AdapterError::Forbidden) => {
                self.queue.clear();
                SaveAnswer::Refused(error)
            }
            // The transport has it and has not answered: the base keeps its place at the front of
            // the queue, and this is not a conflict.
            Err(AdapterError::Pending) => SaveAnswer::Pending,
            Err(error) => SaveAnswer::Refused(error),
        }
    }
}
