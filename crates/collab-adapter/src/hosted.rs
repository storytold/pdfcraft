//! The desktop shell's own room: the socket other participants dial and the cabinet they publish to.
//!
//! Increments 1.21–1.23 gave the adapter a room loop, its two host transports and the cabinet's
//! HTTP endpoint, but nothing opened them for a document a person had on screen. This module is
//! that opening: [`HostConfig`] is what the shell reads from its environment, and [`HostedRoom`]
//! is one document's room — the loop over a real [`SocketHost`] whose commits [`HttpCabinet`]
//! posts to the cabinet.
//!
//! The room starts from the document the window opened, as a [`Seed`] with no cabinet copy named:
//! the first commit publishes version 1 with no `expectedVersion`, and a cabinet that already
//! holds a different copy answers `409`, which the room records as a conflict instead of
//! publishing over it. A room directory that already has a committed base reopens its own state
//! and ignores the seed, exactly like the daemon's restart.
//!
//! [`HostedRoom`] itself is the loop; increment 1.27 moved it onto [`RoomWorker`]'s thread, so a
//! frame never serves the socket and never waits for a cabinet. [`HostedReplica`] is this room's
//! edit path (increment 1.25): the window's own edits are queued on the worker and applied to the
//! window's copy at once, and the changes peers submit are applied to that copy and handed back as
//! the edits that show them. A Save queues the room's commit and its answer arrives on a later
//! frame.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Instant;

use craft_live::Entry;
use pdfcraft_engine::Edit;

use crate::apply::{Access, AdapterError, PdfAdapter};
use crate::change::PdfChange;
use crate::commit::{CabinetError, SaveAnswer, sha256};
use crate::host::{HostDriver, HostTransport, PeerId, Served, SocketHost};
use crate::http::HttpCabinet;
use crate::hub::DocSchema;
use crate::replica::{Replica, Step, Submitted, change_of, step_of, window_edit_of};
use crate::room::{Accepted, RoomLoop, Seed};
use crate::schema::PdfSchema;
use crate::view::PdfView;
use crate::worker::{HostedLoop, PUBLICATION_RETRY_MS, RoomStatus, RoomUpdate, RoomWorker};

/// The socket the shell hosts the room on, e.g. `127.0.0.1:8790`. Unset means the feature is off.
pub const LISTEN_VAR: &str = "PDFCRAFT_COLLAB_LISTEN";
/// The cabinet's identifier of the document, its `fileId`.
pub const FILE_VAR: &str = "PDFCRAFT_COLLAB_FILE";
/// Where the room's durable state lives (`CURRENT`, the base, `journal.jsonl`, `CABINET`).
pub const DATA_VAR: &str = "PDFCRAFT_COLLAB_DATA";
/// The cabinet's commit endpoint, plain `http://host[:port]/path`.
pub const CABINET_VAR: &str = "PDFCRAFT_CABINET_URL";
/// The cabinet's bearer token, when its endpoint asks for one. Never logged.
pub const TOKEN_VAR: &str = "PDFCRAFT_CABINET_TOKEN";

/// What a shell was configured with: where its room listens, which document it is, where its state
/// lives, and which cabinet its commits go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub file: String,
    pub data_dir: PathBuf,
    pub cabinet_url: String,
    pub cabinet_token: Option<String>,
}

impl HostConfig {
    /// The shell's environment. `None` when [`LISTEN_VAR`] is unset — the feature is off and the
    /// app keeps its single-user path — and an error naming the variable when it is set but
    /// incomplete or malformed.
    pub fn from_env() -> Result<Option<Self>, AdapterError> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// [`from_env`](Self::from_env) over a supplied lookup, so a test names the variables without
    /// touching the process's own.
    pub fn from_vars(mut var: impl FnMut(&str) -> Option<String>) -> Result<Option<Self>, AdapterError> {
        let Some(listen) = var(LISTEN_VAR).filter(|value| !value.trim().is_empty()) else { return Ok(None) };
        let listen =
            listen.parse::<SocketAddr>().map_err(|error| AdapterError::Invalid(format!("{LISTEN_VAR} `{listen}` is not an address: {error}")))?;
        let file = required(&mut var, FILE_VAR)?;
        let cabinet_url = required(&mut var, CABINET_VAR)?;
        let data_dir = match var(DATA_VAR) {
            Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
            _ => std::env::temp_dir().join("pdfcraft-collab"),
        };
        let cabinet_token = var(TOKEN_VAR).filter(|token| !token.is_empty());
        Ok(Some(Self { listen, file, data_dir, cabinet_url, cabinet_token }))
    }

    /// The directory of this document's room under [`data_dir`](Self::data_dir): one directory per
    /// `fileId`, with anything outside the portable set replaced so a cabinet's identifier cannot
    /// name a path outside the data directory.
    pub fn room_dir(&self) -> PathBuf {
        self.data_dir.join(room_slug(&self.file))
    }
}

fn required(var: &mut impl FnMut(&str) -> Option<String>, name: &str) -> Result<String, AdapterError> {
    match var(name) {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(AdapterError::Invalid(format!("{LISTEN_VAR} is set but {name} is not"))),
    }
}

/// A directory name that is readable, bounded, and distinct for every `fileId`: the sanitized
/// prefix alone would map `a/b` and `a_b` to one room, so a short digest of the full identifier
/// makes the key collision-free in practice.
fn room_slug(file: &str) -> String {
    const READABLE: usize = 40;
    let mut slug = String::with_capacity(READABLE);
    for character in file.chars() {
        if slug.len() >= READABLE {
            break;
        }
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_') {
            slug.push(character);
        } else {
            slug.push('_');
        }
    }
    if slug.is_empty() || slug == "." || slug == ".." {
        slug = "document".to_owned();
    }
    let digest = sha256(file.as_bytes());
    format!("{slug}-{}", &digest[..16])
}

/// A marker naming the process that owns a room directory.
const OWNER: &str = "OWNER";

/// One live room's ownership of its directory: a second process opening the same room is refused
/// rather than journaling a second history on top of the first. The marker is removed when the
/// room drops; a marker left by a dead process is stale on Linux and is replaced.
struct RoomOwner {
    path: PathBuf,
}

impl Drop for RoomOwner {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn claim_room(dir: &Path) -> Result<RoomOwner, AdapterError> {
    use std::io::Write as _;

    std::fs::create_dir_all(dir).map_err(|error| AdapterError::Invalid(format!("could not create {}: {error}", dir.display())))?;
    let path = dir.join(OWNER);
    let occupied = || AdapterError::Invalid(format!("the room directory {} is open in another process", dir.display()));
    for _ in 0..2 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let _ = write!(file, "{}", std::process::id());
                let _ = file.sync_all();
                return Ok(RoomOwner { path });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let pid = std::fs::read_to_string(&path).ok().and_then(|text| text.trim().parse::<u32>().ok());
                if pid.is_some_and(|pid| !process_alive(pid)) {
                    // A crash left the marker: the previous owner is gone, so the claim may take
                    // the directory after removing it.
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                return Err(occupied());
            }
            Err(error) => return Err(AdapterError::Invalid(format!("could not claim {}: {error}", dir.display()))),
        }
    }
    Err(occupied())
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    pid > 0 && Path::new(&format!("/proc/{pid}")).exists()
}

/// Away from Linux there is no portable liveness check without a dependency; an existing marker is
/// treated as live, which refuses a stale room rather than risking two owners.
#[cfg(not(target_os = "linux"))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// The cabinet's endpoint as `HttpCabinet` hands it to the room, with the bearer token when the
/// environment named one.
fn endpoint(config: &HostConfig) -> Result<HttpCabinet, AdapterError> {
    let cabinet = match HttpCabinet::new(&config.cabinet_url) {
        Ok(cabinet) => cabinet,
        Err(CabinetError::Unavailable(reason)) => {
            // The reason can quote the URL, and a URL can carry credentials the parser refused;
            // name the variable and never echo the configured value.
            let reason = reason.replace(&config.cabinet_url, "<the configured endpoint>");
            return Err(AdapterError::Live(format!("{CABINET_VAR} is not usable: {reason}")));
        }
        Err(CabinetError::Stale { .. }) => {
            return Err(AdapterError::Live("the cabinet endpoint answered a stale copy before any commit".to_owned()));
        }
    };
    Ok(match &config.cabinet_token {
        Some(token) => cabinet.with_token(token.clone()),
        None => cabinet,
    })
}

/// One document's room as the desktop shell owns it: the socket peers dial, the cabinet the base
/// goes to, and the clock the forced-commit policy runs on.
///
/// [`pump`](Self::pump) serves the socket and ticks the room's clock; since increment 1.27 the
/// [`RoomWorker`] calls it on its own thread, and the window only asks the room for its state.
/// [`address`](Self::address) is what an invitation names, and [`conflict`](Self::conflict) /
/// [`pending`](Self::pending) are what the window shows about the publication.
pub struct HostedRoom {
    driver: HostDriver<HttpCabinet, SocketHost>,
    started: Instant,
    file: String,
    address: SocketAddr,
    /// The next pump that may retry a queued publication after a retryable refusal.
    next_publish_ms: u64,
    /// This process's claim on the room directory, released when the room drops.
    _owner: RoomOwner,
}

impl HostedRoom {
    /// Open `config`'s room, seeded with the bytes of the document the window opened.
    ///
    /// The socket binds first, so a taken address fails before any state is written. The room's
    /// directory is created by the store; a directory that already has a committed base reopens
    /// that state and does not re-seed.
    pub fn open(config: &HostConfig, document: Vec<u8>) -> Result<Self, AdapterError> {
        // The documented contract is a loopback listener: the socket host has no admission step,
        // so a bind on another interface would serve the document and its journal to the network.
        if !config.listen.ip().is_loopback() {
            return Err(AdapterError::Invalid(format!("{LISTEN_VAR} `{}` is not a loopback address", config.listen)));
        }
        let host = SocketHost::listen(config.listen)?;
        let address = host.local_addr()?;
        let owner = claim_room(&config.room_dir())?;
        let cabinet = endpoint(config)?;
        let seed = Seed { bytes: document, etag: None, cabinet_version: None };
        let room = RoomLoop::open(cabinet, config.file.clone(), config.room_dir(), Some(seed))?;
        Ok(Self {
            driver: HostDriver::new(room, host),
            started: Instant::now(),
            file: config.file.clone(),
            address,
            next_publish_ms: 0,
            _owner: owner,
        })
    }

    /// The address peers dial.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The cabinet's identifier of the document.
    pub fn file(&self) -> &str {
        &self.file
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

    /// The last refused publication, when the cabinet answered `409`: the window shows the room as
    /// dirty until an operator resolves the copy.
    pub fn conflict(&self) -> Option<&str> {
        self.driver.room().conflict()
    }

    /// Whether a base waits for the cabinet.
    pub fn pending(&self) -> bool {
        self.driver.room().pending()
    }

    /// Whether the cabinet is known to hold this room's base (a version and its etag). A room the
    /// cabinet has never taken has nothing to commit until its first accepted change: its first
    /// base is version 1, so [`commit_now`](Self::commit_now) answers `Idle` while the journal is
    /// empty even though the cabinet has no copy.
    pub fn published(&self) -> bool {
        self.driver.room().control().cabinet().is_some()
    }

    /// Why the room stopped accepting changes, when a journal write failed after an apply.
    pub fn poisoned(&self) -> Option<&str> {
        self.driver.room().poisoned()
    }

    /// Milliseconds since the room opened: the host's own clock for the forced-commit policy.
    pub fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Serve what the socket has now and tick the forced-commit policy on the room's own clock.
    pub fn pump(&mut self) -> Result<Served, AdapterError> {
        self.pump_at(self.elapsed_ms())
    }

    /// [`pump`](Self::pump) at a supplied millisecond count, so a test drives the clock. A base
    /// the cabinet refused for a retryable reason is published again on the retry cadence: the
    /// forced-commit policy alone would never look at it once the journal is empty.
    pub fn pump_at(&mut self, now_ms: u64) -> Result<Served, AdapterError> {
        let served = self.driver.pump(now_ms)?;
        if self.driver.room().pending() && now_ms >= self.next_publish_ms {
            self.driver.room_mut().publish();
            self.next_publish_ms = now_ms.saturating_add(PUBLICATION_RETRY_MS);
        }
        Ok(served)
    }

    /// The document as the room stands now — its committed base plus every journaled change — so
    /// the window's own replica opens on the same state this room serves.
    pub fn base_bytes(&self) -> Result<Vec<u8>, AdapterError> {
        self.driver.room().room().save()
    }

    /// The commit lock, as File › Save in the hosted window calls it (increment 1.26): the room's
    /// replica becomes the base at its last accepted version, the journal is dropped and the base
    /// goes to the publication queue, which runs after the lock. `Idle` when the cabinet already
    /// holds the base; a refusal (an unreachable cabinet, a `409`) leaves the room dirty.
    pub fn commit_now(&mut self) -> SaveAnswer {
        let answer = self.driver.room_mut().commit_now();
        // A refusal just asked the cabinet: the next attempt is the retry cadence away, not the
        // very next frame, so a cabinet that is down is not hammered by every tick.
        self.next_publish_ms = self.elapsed_ms().saturating_add(PUBLICATION_RETRY_MS);
        answer
    }

    /// Publish what the queue holds without a new commit: the worker's retry cadence, or a window
    /// that asks for the queued base again.
    pub fn publish_now(&mut self) -> SaveAnswer {
        self.driver.room_mut().publish()
    }

    /// Accept one change the window itself made: the same role, bounds, journal record and forced
    /// commit order a peer's submission takes.
    pub(crate) fn submit_local(&mut self, actor: &str, change: PdfChange) -> Result<Accepted, AdapterError> {
        let ms = self.elapsed_ms();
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

/// The desktop room as the worker sees it: the socket transport and the cabinet behind the same
/// contract the browser's page room implements, so one loop serves both shells.
impl HostedLoop for HostedRoom {
    fn pump_at(&mut self, now_ms: u64) -> Result<Served, AdapterError> {
        HostedRoom::pump_at(self, now_ms)
    }

    /// The desktop room reads its own clock; the page's clock is the one its room stores.
    fn set_now(&mut self, _now_ms: u64) {}

    fn elapsed_ms(&self) -> u64 {
        HostedRoom::elapsed_ms(self)
    }

    fn submit_local(&mut self, actor: &str, change: PdfChange) -> Result<Accepted, AdapterError> {
        HostedRoom::submit_local(self, actor, change)
    }

    fn take_accepted(&mut self) -> Vec<(u64, PdfChange)> {
        HostedRoom::take_accepted(self)
    }

    fn broadcast(&mut self, version: u64, change: &PdfChange) -> Result<(), AdapterError> {
        HostedRoom::broadcast(self, version, change)
    }

    fn commit_now(&mut self) -> SaveAnswer {
        HostedRoom::commit_now(self)
    }

    fn publish_now(&mut self) -> SaveAnswer {
        HostedRoom::publish_now(self)
    }

    fn base_bytes(&self) -> Result<Vec<u8>, AdapterError> {
        HostedRoom::base_bytes(self)
    }

    fn version(&self) -> u64 {
        HostedRoom::version(self)
    }

    fn pending(&self) -> bool {
        HostedRoom::pending(self)
    }

    fn published(&self) -> bool {
        HostedRoom::published(self)
    }

    fn conflict(&self) -> Option<&str> {
        HostedRoom::conflict(self)
    }

    fn poisoned(&self) -> Option<&str> {
        HostedRoom::poisoned(self)
    }

    fn peers(&self) -> Vec<PeerId> {
        HostedRoom::peers(self)
    }
}

/// The window's own edit path when it hosts the room (increments 1.25–1.27): the room's worker and
/// the window's copy of that room's document.
///
/// [`PdfReplica`](crate::replica::PdfReplica) joins a relay session; this replica serves the room
/// the window hosts. Every window edit is mapped to a [`PdfChange`], queued on the room's
/// [`RoomWorker`] (role, bounds, journal, forced commit), and applied to the window's copy at once.
/// A change a peer submitted is read off the worker after [`pump`](Self::pump), applied to the same
/// copy and handed back as the edit that shows it. The whole-string properties take the
/// merge-class path: this room has no `Texts` behind it, so a concurrent body write is ordered by
/// the room, not merged character by character. A submission the room refuses after the window
/// applied it comes back as a notice, and nothing the window calls reaches the network.
pub struct HostedReplica {
    /// The room's own loop, on its thread (increment 1.27): submissions and a Save are requests,
    /// and the network never runs on the window's frame.
    worker: RoomWorker,
    /// The window's copy of the room's document: what an edit is mapped against and what the
    /// window applies originally showed.
    window: PdfAdapter,
    /// The author a submission carries, and the prefix of the `/NM` a new comment writes.
    actor: String,
    next_name: u64,
    /// Peer changes the room accepted but the window has not shown yet, in the room's order.
    pending: Vec<PdfChange>,
    /// The room's last reported state, read without asking the room.
    status: RoomStatus,
    /// Save answers the room handed over and the window has not acted on yet.
    answers: VecDeque<(SaveAnswer, Option<Vec<u8>>)>,
    /// Publications the room ran on its own (a forced commit or the retry cadence).
    published: Option<SaveAnswer>,
    /// Submissions the room refused after the window had applied them.
    refusals: Vec<String>,
    file: String,
    address: SocketAddr,
    started: Instant,
    history: Vec<Step>,
    redo: Vec<Step>,
}

impl HostedReplica {
    /// Bind the window's copy to the room it serves, as the author `host`.
    pub fn new(room: HostedRoom) -> Result<Self, AdapterError> {
        Self::with_actor(room, "host")
    }

    /// [`new`](Self::new) with an explicit author: a shell that knows its participant name passes
    /// it, so the comment names and the journal's actors match what the peers see.
    pub fn with_actor(room: HostedRoom, actor: impl Into<String>) -> Result<Self, AdapterError> {
        let bytes = room.base_bytes()?;
        let file = room.file().to_owned();
        let address = room.address();
        let status = RoomStatus::of(&room);
        let window = PdfAdapter::open(&file, bytes)?;
        // The room moves to its thread only once the window's copy exists: a refused document
        // leaves the room on the caller's stack, where `HostedRoom`'s owner marker is released.
        let worker = RoomWorker::spawn(room)?;
        Ok(Self {
            worker,
            window,
            actor: actor.into(),
            next_name: 0,
            pending: Vec::new(),
            status,
            answers: VecDeque::new(),
            published: None,
            refusals: Vec::new(),
            file,
            address,
            started: Instant::now(),
            history: Vec::new(),
            redo: Vec::new(),
        })
    }

    /// The address peers dial.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The cabinet's identifier of the document.
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The last accepted version, as the room last reported it.
    pub fn version(&self) -> u64 {
        self.status.version
    }

    /// The cabinet's last refusal, when it answered `409`.
    pub fn conflict(&self) -> Option<&str> {
        self.status.conflict.as_deref()
    }

    /// Whether a base waits for the cabinet.
    pub fn pending(&self) -> bool {
        self.status.pending
    }

    /// Whether the cabinet is known to hold this room's base; see [`HostedRoom::published`].
    pub fn published(&self) -> bool {
        self.status.published
    }

    /// Why the room stopped accepting changes.
    pub fn poisoned(&self) -> Option<&str> {
        self.status.poisoned.as_deref()
    }

    /// Milliseconds since the room opened: the window's clock, not the room's, so this never
    /// waits for the worker.
    pub fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// File › Save in the hosted window (increments 1.26–1.27): queue the room's commit lock and
    /// publication. The answer — `Committed`, `Idle` or `Refused` — arrives on a later frame as
    /// [`take_commits`](Self::take_commits), so the click returns without waiting for the cabinet.
    pub fn request_commit(&mut self) -> Result<(), AdapterError> {
        self.worker.commit()
    }

    /// Queue a publication of what the queue already holds, with no new commit.
    pub fn request_publish(&mut self) -> Result<(), AdapterError> {
        self.worker.publish()
    }

    /// The Save answers the room handed over, oldest first, each with the base it committed.
    pub fn take_commits(&mut self) -> Vec<(SaveAnswer, Option<Vec<u8>>)> {
        self.answers.drain(..).collect()
    }

    /// The publications the room ran on its own since the last call, with the newest last.
    pub fn take_published(&mut self) -> Option<SaveAnswer> {
        self.published.take()
    }

    /// The submissions the room refused since the last call, with the reason it gave.
    pub fn take_refusals(&mut self) -> Vec<String> {
        std::mem::take(&mut self.refusals)
    }

    /// Read what the room reported since the last call. Nothing here waits for the worker: the
    /// socket, the journal and the publication are the worker's, this only takes its answers.
    pub fn pump(&mut self) -> Result<Served, AdapterError> {
        self.pump_at(self.elapsed_ms())
    }

    /// [`pump`](Self::pump) at a supplied millisecond count. The count is the window's; the room
    /// ticks on its own clock, so a test still drives the room through [`HostedRoom`] or through
    /// the worker's real cadence.
    pub fn pump_at(&mut self, _now_ms: u64) -> Result<Served, AdapterError> {
        let mut handled = 0;
        for update in self.worker.drain()? {
            handled += 1;
            match update {
                RoomUpdate::Status(status) => self.status = status,
                RoomUpdate::Accepted(changes) => self.pending.extend(changes),
                RoomUpdate::Published(answer) => self.published = Some(answer),
                RoomUpdate::Committed { answer, base } => self.answers.push_back((answer, base)),
                RoomUpdate::Refused(reason) => self.refusals.push(reason),
            }
        }
        // The room publishes on its own thread: what it published is read with
        // [`take_published`](Self::take_published), not in a frame's return value.
        Ok(Served { handled, committed: None })
    }

    /// A name for a comment the window adds: the room addresses it by `/NM`, so this replica writes
    /// the one it will show.
    fn name(&mut self) -> String {
        let number = self.next_name;
        self.next_name = self.next_name.saturating_add(1);
        format!("{}-c{number}", self.actor)
    }

    /// The window edit that puts one model change into this copy.
    fn receive_change(&mut self, change: &PdfChange) -> Result<Option<Edit>, AdapterError> {
        let before = self.window.view();
        let window = window_edit_of(change, &before)?;
        self.window.apply(change.clone())?;
        Ok(Some(window))
    }

    /// Submit one window edit through the room's worker and apply it to this copy: the room takes
    /// it in this order and broadcasts it to the peers, and this copy shows it at once. A refusal
    /// the room reports later is a notice, not a silent divergence.
    fn submit_edit(&mut self, edit: &Edit) -> Result<Submitted, AdapterError> {
        let view = self.window.view();
        let change = change_of(edit, &view, &mut || self.name())?;
        // A locally built change must fail the same bounds a body read from the wire fails.
        change.check()?;
        self.worker.submit(&self.actor, change.clone())?;
        let applied = self.window.apply(change.clone())?;
        let window = match &change {
            PdfChange::AddAnnotation { .. } => window_edit_of(&change, &view)?,
            _ => edit.clone(),
        };
        if let Some(step) = step_of(&change, &applied).or_else(|| text_step(&change, &view)) {
            self.history.push(step);
        }
        // A new edit is a new branch: what Undo took back is no longer the next Redo.
        self.redo.clear();
        Ok(Submitted { window, entries: Vec::new() })
    }

    /// Submit a change as an ordinary operation: the room sequences it, this copy applies it and
    /// the window gets the edit that shows it. An undo or a redo is such a submission.
    fn publish(&mut self, change: PdfChange) -> Result<Edit, AdapterError> {
        change.check()?;
        let before = self.window.view();
        let window = window_edit_of(&change, &before)?;
        self.worker.submit(&self.actor, change.clone())?;
        self.window.apply(change)?;
        Ok(window)
    }
}

/// The per-user undo of a whole-string change: the value it replaced. The hosted room has no
/// `Texts`, so the inverse is an ordinary change submitted again and ordered by the room.
fn text_step(change: &PdfChange, view: &PdfView) -> Option<Step> {
    match change {
        PdfChange::SetAnnotationContents { name, text } => {
            let before = view.annotation(name)?.contents.clone().unwrap_or_default();
            if &before == text {
                return None;
            }
            Some(Step::Change {
                redo: Box::new(change.clone()),
                undo: Box::new(PdfChange::SetAnnotationContents { name: name.clone(), text: before }),
            })
        }
        PdfChange::SetFieldValue { name, value } => {
            let before = view.field(name)?.value.clone().unwrap_or_default();
            if &before == value {
                return None;
            }
            Some(Step::Change { redo: Box::new(change.clone()), undo: Box::new(PdfChange::SetFieldValue { name: name.clone(), value: before }) })
        }
        _ => None,
    }
}

impl Replica for HostedReplica {
    fn view(&self) -> PdfView {
        self.window.view()
    }

    /// This copy's bytes: the window's own state, which is what it shows. A Save publishes the
    /// room's base, and the answer carries those bytes, so this is not the published document.
    fn base(&self) -> Result<Vec<u8>, AdapterError> {
        self.window.save()
    }

    fn submit(&mut self, edit: &Edit) -> Result<Submitted, AdapterError> {
        self.submit_edit(edit)
    }

    fn receive(&mut self, entry: &Entry) -> Result<Option<Edit>, AdapterError> {
        let change = PdfSchema.change(&entry.body)?;
        self.receive_change(&change)
    }

    fn catch_up(&mut self) -> Result<Vec<Edit>, AdapterError> {
        let pending = std::mem::take(&mut self.pending);
        let mut edits = Vec::with_capacity(pending.len());
        for change in &pending {
            if let Some(edit) = self.receive_change(change)? {
                edits.push(edit);
            }
        }
        Ok(edits)
    }

    fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn undo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        let Some(step) = self.history.pop() else { return Ok(Vec::new()) };
        let edits = match &step {
            Step::Change { undo, .. } => vec![self.publish((**undo).clone())?],
            Step::Batch { undo, .. } => undo.iter().cloned().map(|change| self.publish(change)).collect::<Result<Vec<_>, _>>()?,
            // This replica never records a `Texts` step: a whole-string edit is a `Change` above.
            Step::Text { .. } => Vec::new(),
        };
        self.redo.push(step);
        Ok(edits)
    }

    fn redo(&mut self) -> Result<Vec<Edit>, AdapterError> {
        let Some(step) = self.redo.pop() else { return Ok(Vec::new()) };
        let edits = match &step {
            Step::Change { redo, .. } => vec![self.publish((**redo).clone())?],
            Step::Batch { redo, .. } => redo.iter().cloned().map(|change| self.publish(change)).collect::<Result<Vec<_>, _>>()?,
            Step::Text { .. } => Vec::new(),
        };
        self.history.push(step);
        Ok(edits)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Duration;

    use super::*;
    use crate::host::{AccessWire, PeerMessage, Publication, RoomMessage};
    use crate::store::scratch_dir;
    use crate::tests::{fixture, note};

    fn config(dir: &std::path::Path, cabinet_url: &str) -> HostConfig {
        HostConfig {
            listen: "127.0.0.1:0".parse().expect("the loopback address parses"),
            file: "file-1".to_owned(),
            data_dir: dir.to_path_buf(),
            cabinet_url: cabinet_url.to_owned(),
            cabinet_token: Some("token-1".to_owned()),
        }
    }

    #[test]
    fn the_host_config_reads_its_variables_and_stays_off_without_a_listen() {
        let none = HostConfig::from_vars(|_| None).expect("an empty environment is not an error");
        assert!(none.is_none(), "no listen variable means the feature is off");

        let full = HostConfig::from_vars(|name| match name {
            LISTEN_VAR => Some("127.0.0.1:8790".to_owned()),
            FILE_VAR => Some("file-7".to_owned()),
            CABINET_VAR => Some("http://127.0.0.1:8080/cabinet/commit".to_owned()),
            TOKEN_VAR => Some("secret".to_owned()),
            _ => None,
        })
        .expect("a complete environment parses")
        .expect("the feature is on");
        assert_eq!(full.listen, "127.0.0.1:8790".parse::<SocketAddr>().expect("the address parses"));
        assert_eq!(full.file, "file-7");
        assert_eq!(full.cabinet_url, "http://127.0.0.1:8080/cabinet/commit");
        assert_eq!(full.cabinet_token.as_deref(), Some("secret"));
        assert!(full.data_dir.ends_with("pdfcraft-collab"), "without a data variable the default folder is used");
        assert_eq!(full.room_dir().parent(), Some(full.data_dir.as_path()), "the room stays under the data folder");
        assert!(
            full.room_dir().file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("file-7-")),
            "the room directory is the readable id plus a digest"
        );

        let missing_file = HostConfig::from_vars(|name| (name == LISTEN_VAR).then(|| "127.0.0.1:8790".to_owned()));
        assert!(matches!(missing_file, Err(AdapterError::Invalid(ref message)) if message.contains(FILE_VAR)), "an incomplete setup names the gap");

        let broken = HostConfig::from_vars(|name| match name {
            LISTEN_VAR => Some("not-an-address".to_owned()),
            FILE_VAR => Some("file-7".to_owned()),
            CABINET_VAR => Some("http://127.0.0.1:8080/commit".to_owned()),
            _ => None,
        });
        assert!(matches!(broken, Err(AdapterError::Invalid(ref message)) if message.contains(LISTEN_VAR)));
    }

    #[test]
    fn a_cabinet_file_id_cannot_name_a_path_outside_the_data_folder() {
        assert!(room_slug("../../etc/passwd").starts_with(".._.._etc_passwd-"), "the readable prefix is sanitized");
        assert!(!room_slug("../../etc/passwd").contains('/'), "no identifier can name a path");
        assert!(room_slug("..").starts_with("document-"));
        assert!(room_slug("").starts_with("document-"));
        assert!(room_slug("file-7").starts_with("file-7-"));
        assert_ne!(room_slug("a/b"), room_slug("a_b"), "two identifiers that sanitize alike still get two rooms");
    }

    /// A cabinet endpoint answering one prepared response, and the callback body it read.
    fn cabinet_stub(status: u16, body: &'static str) -> (SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        cabinet_stub_answers(vec![(status, body)])
    }

    /// A cabinet stub with one prepared answer per connection: a retry reaches the next answer.
    fn cabinet_stub_answers(answers: Vec<(u16, &'static str)>) -> (SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the cabinet stub listens");
        let address = listener.local_addr().expect("the stub has an address");
        let seen: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> = std::sync::Arc::default();
        let recorded = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().expect("the stub accepts");
                let request = read_request(&mut stream);
                if let Ok(value) = serde_json::from_slice(&request) {
                    recorded.lock().expect("the stub's record opens").push(value);
                }
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).expect("the stub answers");
            }
        });
        (address, seen)
    }

    fn read_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            if let Some(split) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buffer[..split]);
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length:").and_then(|value| value.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                if buffer.len() >= split + 4 + length {
                    return buffer[split + 4..split + 4 + length].to_vec();
                }
            }
            let read = stream.read(&mut chunk).expect("the request arrives");
            if read == 0 {
                return Vec::new();
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
    }

    /// One dialled peer speaking the socket host's length-prefixed frames.
    struct Client {
        stream: std::net::TcpStream,
        buffer: Vec<u8>,
    }

    impl Client {
        fn connect(addr: SocketAddr) -> Self {
            let stream = std::net::TcpStream::connect(addr).expect("the peer dials the room");
            stream.set_nonblocking(true).expect("the peer reads without blocking");
            Self { stream, buffer: Vec::new() }
        }

        fn write(&mut self, message: &PeerMessage) {
            let body = serde_json::to_vec(message).expect("the message writes");
            let mut frame = Vec::with_capacity(4 + body.len());
            frame.extend_from_slice(&u32::try_from(body.len()).expect("the frame fits").to_be_bytes());
            frame.extend_from_slice(&body);
            self.stream.write_all(&frame).expect("the frame is dialled");
        }

        fn next(&mut self) -> Option<RoomMessage> {
            let mut chunk = [0u8; 8 * 1024];
            loop {
                match self.stream.read(&mut chunk) {
                    Ok(0) => return None,
                    Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                    Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => break,
                    Err(_) => return None,
                }
            }
            if self.buffer.len() < 4 {
                return None;
            }
            let len = u32::from_be_bytes([self.buffer[0], self.buffer[1], self.buffer[2], self.buffer[3]]) as usize;
            if self.buffer.len() < 4 + len {
                return None;
            }
            let body: Vec<u8> = self.buffer[4..4 + len].to_vec();
            self.buffer.drain(..4 + len);
            serde_json::from_slice(&body).ok()
        }
    }

    /// Pump to a generous overall deadline, keeping the synthetic room time fixed: a nonblocking
    /// socket offers no delivery bound, so a fixed pump count could return before the answer.
    fn settle(room: &mut HostedRoom, now: u64) {
        for _ in 0..600 {
            room.pump_at(now).expect("the socket pump runs");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_hosted_room_serves_the_socket_and_publishes_the_base_over_the_callback() {
        let (cabinet, seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-room");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let mut room = HostedRoom::open(&config, fixture(1)).expect("the room opens on the document");
        assert_eq!(room.file(), "file-1");
        let address = room.address();
        assert_ne!(address.port(), 0, "a free loopback port was chosen");

        let mut ada = Client::connect(address);
        ada.write(&PeerMessage::Join);
        settle(&mut room, 1_000);
        let Some(RoomMessage::Joined { version, base, tail, .. }) = ada.next() else {
            panic!("the join is answered over the socket");
        };
        assert_eq!((version, tail.len()), (0, 0), "the seed is the committed base and there is no tail");
        assert!(base.starts_with("JVBERi0"), "the base is the document, base64");
        assert_eq!(room.peers().len(), 1, "the dialled peer is a participant");

        ada.write(&PeerMessage::Submit { actor: "ada".to_owned(), access: AccessWire::Edit, change: note("hello", "first", "ada").to_value() });
        settle(&mut room, 2_000);
        assert!(matches!(ada.next(), Some(RoomMessage::Accepted { version: 1, published: None })), "the change is accepted and not yet forced");
        assert_eq!(room.version(), 1);

        ada.write(&PeerMessage::Commit);
        settle(&mut room, 3_000);
        assert!(
            matches!(ada.next(), Some(RoomMessage::Published { answer: Publication::Committed { version: 1, .. } })),
            "the commit is published through the real HTTP callback"
        );
        assert!(!room.pending(), "the queue drained");

        let seen = seen.lock().expect("the stub's record opens");
        assert_eq!(seen.len(), 1, "one callback per published base");
        assert_eq!(seen[0]["fileId"], "file-1");
        assert_eq!(seen[0]["version"], 1);
        assert!(seen[0].get("expectedVersion").is_none(), "the room starts without a copy the cabinet named");
        assert!(config.room_dir().join(crate::store::CURRENT).exists(), "the room keeps its state under the data folder");
    }

    #[test]
    fn a_reopened_room_keeps_its_committed_base_and_ignores_the_new_seed() {
        let (cabinet, seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-reopen");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let mut first = HostedRoom::open(&config, fixture(1)).expect("the room opens the first time");
        let address = first.address();
        let mut ada = Client::connect(address);
        ada.write(&PeerMessage::Submit { actor: "ada".to_owned(), access: AccessWire::Edit, change: note("hello", "first", "ada").to_value() });
        settle(&mut first, 1_000);
        ada.write(&PeerMessage::Commit);
        settle(&mut first, 2_000);
        assert_eq!(first.version(), 1);
        drop(first);

        // The same directory opens its own base and journal; the seed the window would hand it is
        // not applied and the cabinet is not asked again.
        let mut reopened = HostedRoom::open(&config, fixture(1)).expect("the room reopens");
        assert_eq!(reopened.version(), 1, "the committed base is the room's, not the window's new bytes");
        assert!(!reopened.pending(), "nothing waits for the cabinet after a clean commit");
        assert_eq!(seen.lock().expect("the stub's record opens").len(), 1, "the reopen published nothing");

        // The version alone would not prove which base is served: join and read the bytes.
        let mut bo = Client::connect(reopened.address());
        bo.write(&PeerMessage::Join);
        settle(&mut reopened, 3_000);
        let Some(RoomMessage::Joined { version, base, tail, .. }) = bo.next() else {
            panic!("the reopened room answers the join");
        };
        use base64::Engine as _;
        let base = base64::engine::general_purpose::STANDARD.decode(base).expect("the base decodes");
        assert_eq!((version, tail.len()), (1, 0), "the committed base and no tail");
        assert!(base.windows(5).any(|window| window == b"hello"), "the peer receives the committed note, not the new seed");
    }

    fn edit_note(contents: &str, author: &str) -> Edit {
        let shape = pdfcraft_engine::Shape::Note { at: [40.0, 150.0], icon: pdfcraft_engine::NoteIcon::Comment };
        Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
            page: 0,
            style: pdfcraft_engine::Style::default_for(&shape),
            shape,
            contents: contents.to_owned(),
            author: author.to_owned(),
        })
    }

    fn settle_replica(replica: &mut HostedReplica, now: u64) {
        for _ in 0..600 {
            replica.pump_at(now).expect("the socket pump runs");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Drive the window's clock until the room reports `done`, which the worker does on its own
    /// thread: the window never waits for the answer inside the call that asked for it.
    fn wait_for(replica: &mut HostedReplica, mut done: impl FnMut(&mut HostedReplica) -> bool) -> bool {
        for _ in 0..600 {
            replica.pump_at(0).expect("the window reads the room");
            if done(replica) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    /// File › Save from the window's side: the request returns at once and the answer arrives on
    /// a later window tick.
    fn commit_answer(replica: &mut HostedReplica) -> SaveAnswer {
        replica.request_commit().expect("the Save is queued for the room");
        let mut answer = None;
        let asked = wait_for(replica, |replica| {
            let Some((next, _base)) = replica.take_commits().into_iter().next() else { return false };
            answer = Some(next);
            true
        });
        assert!(asked, "the room answers the Save");
        answer.expect("the answer was taken")
    }

    #[test]
    fn the_windows_edit_reaches_the_room_and_every_peer() {
        let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-replica-edit");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let address = room.address();
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");

        let mut ada = Client::connect(address);
        ada.write(&PeerMessage::Join);
        settle_replica(&mut replica, 1_000);
        assert!(matches!(ada.next(), Some(RoomMessage::Joined { .. })), "the peer joins the window's room");

        let submitted = replica.submit(&edit_note("from the window", "owner")).expect("the room takes the window's edit");
        assert!(matches!(submitted.window, Edit::AddAnnotationNamed(..)), "the window writes the room's name");
        assert!(submitted.entries.is_empty(), "the hosted room has no relay entries");
        assert!(wait_for(&mut replica, |replica| replica.version() == 1), "the room reports the accepted version");
        assert_eq!(replica.view().annotations.len(), 1, "the window's own copy shows the edit");
        assert!(replica.can_undo(), "the window has its own edit to undo");

        let applied = ada.next();
        let Some(RoomMessage::Applied { version, change }) = applied else {
            panic!("the peer receives the window's accepted change");
        };
        assert_eq!(version, 1);
        assert!(change["nm"].as_str().is_some_and(|name| name.starts_with("host-c")), "the room names the window's comment");
    }

    #[test]
    fn a_peers_change_reaches_the_window_copy() {
        let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-replica-remote");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let address = room.address();
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");

        let mut ada = Client::connect(address);
        ada.write(&PeerMessage::Join);
        settle_replica(&mut replica, 1_000);
        assert!(matches!(ada.next(), Some(RoomMessage::Joined { .. })));

        ada.write(&PeerMessage::Submit { actor: "ada".to_owned(), access: AccessWire::Edit, change: note("peer", "hello", "ada").to_value() });
        settle_replica(&mut replica, 2_000);
        assert!(matches!(ada.next(), Some(RoomMessage::Accepted { version: 1, .. })), "the room accepts the peer's change");

        let edits = replica.catch_up().expect("the window reads what the room accepted");
        assert_eq!(edits.len(), 1, "the peer's change is one window edit");
        assert!(matches!(edits[0], Edit::AddAnnotationNamed(..)));
        assert_eq!(replica.view().annotations.len(), 1, "the window's copy shows the peer's note");
        assert!(!replica.can_undo(), "a peer's change is never the window's undo");
    }

    #[test]
    fn the_windows_undo_is_a_new_operation_every_peer_sees() {
        let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-replica-undo");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let address = room.address();
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");

        let mut ada = Client::connect(address);
        ada.write(&PeerMessage::Join);
        settle_replica(&mut replica, 1_000);
        assert!(matches!(ada.next(), Some(RoomMessage::Joined { .. })));

        replica.submit(&edit_note("take me back", "owner")).expect("the add is accepted");
        let undone = replica.undo().expect("the undo is a new change");
        assert_eq!(undone.len(), 1, "the undo is one window edit");
        assert!(wait_for(&mut replica, |replica| replica.version() == 2), "the undo is a second ordered change");
        assert!(replica.view().annotations.is_empty(), "the window's copy is back to before the add");
        assert!(replica.can_redo(), "the undone edit can be redone");

        assert!(matches!(ada.next(), Some(RoomMessage::Applied { version: 1, .. })), "the peer sees the add");
        let Some(RoomMessage::Applied { version: 2, change }) = ada.next() else {
            panic!("the peer sees the undo as another change");
        };
        assert_eq!(change["action"], "annotation.delete", "the undo deletes what was added");
    }

    /// File › Save in the hosted window is the room's own commit (increment 1.26): one base goes
    /// to the cabinet with the room's version and digest, the journal goes into it, and the answer
    /// is the receipt the window marks the document saved with.
    #[test]
    fn a_hosted_windows_save_commits_the_room_and_the_cabinet_answers_with_a_receipt() {
        let (cabinet, seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-save");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");
        replica.submit(&edit_note("save me", "owner")).expect("the room takes the window's edit");

        let answer = commit_answer(&mut replica);
        let SaveAnswer::Committed(committed) = answer else { panic!("the Save commits the room: {answer:?}") };
        assert_eq!(committed.version, 1, "the receipt names the room's own version");
        assert_eq!(committed.etag, "etag-1");
        assert_eq!(replica.version(), 1);
        assert!(!replica.pending(), "the publication queue drained");
        assert_eq!(replica.conflict(), None);

        let seen = seen.lock().expect("the stub's record opens");
        assert_eq!(seen.len(), 1, "one callback per Save");
        assert_eq!(seen[0]["fileId"], "file-1");
        assert_eq!(seen[0]["version"], 1);
        assert!(seen[0].get("expectedVersion").is_none(), "the room's first commit names no predecessor");
        // The base the cabinet was handed is the room's state: the journal went into it, so a
        // replay has nothing left after the base.
        let store = crate::store::Store::open(config.room_dir()).expect("the room's store opens");
        let base = store.base().expect("the base reads").expect("the Save wrote a base");
        assert_eq!(seen[0]["sha256"], crate::commit::sha256(&base), "the cabinet's digest is the committed base");
        let replay = store.replay().expect("the base replays");
        assert!(replay.records.is_empty(), "the journal is part of the base now");
        assert_eq!((replay.version, replay.epoch), (1, 0), "the base is committed at the room's version");
    }

    /// A Save with the cabinet unreachable is a refusal, not a file write (increment 1.26): the
    /// base stays queued with the room's version, a retry refuses again while the cabinet is away,
    /// and nothing but the room's own state appears beside the document.
    #[test]
    fn a_save_with_the_cabinet_down_is_refused_and_the_base_stays_queued() {
        // A port nothing listens on: the offline window's cabinet, without an environment variable
        // deciding whether the case runs.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port is found");
        let cabinet = listener.local_addr().expect("the address reads");
        drop(listener);
        let dir = scratch_dir("hosted-save-offline");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");
        replica.submit(&edit_note("offline", "owner")).expect("the room takes the edit with no cabinet");

        assert!(matches!(commit_answer(&mut replica), SaveAnswer::Refused(_)), "an unreachable cabinet refuses the Save");
        assert!(replica.pending(), "the base waits for the cabinet");
        assert_eq!(replica.conflict(), None, "an unreachable cabinet is not a 409");
        assert_eq!(replica.version(), 1, "the room keeps the version it accepted");

        assert!(matches!(commit_answer(&mut replica), SaveAnswer::Refused(_)), "a retry is refused while the cabinet is away");
        assert!(replica.pending(), "the base is still queued, never silently dropped");
        let entries: Vec<_> = std::fs::read_dir(&dir).expect("the data folder reads").map(|entry| entry.expect("an entry").file_name()).collect();
        assert_eq!(
            entries,
            vec![config.room_dir().file_name().expect("the room directory has a name").to_os_string()],
            "a refused Save writes no document beside the room"
        );
    }

    /// A room with no accepted change has no base the cabinet can take: its first version is 1, so
    /// Save answers `Idle` and the window must not read that as "the cabinet has it".
    #[test]
    fn an_unedited_room_has_nothing_to_commit_until_its_first_change() {
        let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-save-empty");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");
        assert!(!replica.published(), "the seed is the room's base, not a copy the cabinet named");

        assert!(matches!(commit_answer(&mut replica), SaveAnswer::Idle), "an empty journal has nothing to commit");
        assert!(!replica.pending(), "and nothing waits for the cabinet");
        assert!(!replica.published(), "the cabinet still has no copy");
    }

    #[test]
    fn two_file_ids_that_sanitize_alike_get_different_room_directories() {
        let dir = scratch_dir("hosted-slug");
        let mut first = config(&dir, "http://127.0.0.1:1/x");
        let mut second = first.clone();
        first.file = "a/b".to_owned();
        second.file = "a_b".to_owned();
        assert_ne!(first.room_dir(), second.room_dir(), "a slash and an underscore name two rooms");
        assert!(first.room_dir().file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("a_b-")));
    }

    #[test]
    fn a_second_live_owner_of_one_room_directory_is_refused() {
        let (cabinet, _seen) = cabinet_stub(200, r#"{"version":1,"etag":"etag-1"}"#);
        let dir = scratch_dir("hosted-owner");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let first = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let reason = match HostedRoom::open(&config, fixture(1)) {
            Err(AdapterError::Invalid(reason)) => reason,
            Err(other) => panic!("the refusal is not a configuration error: {other}"),
            Ok(_) => panic!("a second owner opened the same room directory"),
        };
        assert!(reason.contains(&config.room_dir().display().to_string()), "the refusal names the open directory: {reason}");
        drop(first);
        // The owner's marker went with the room, so the directory can be opened again.
        HostedRoom::open(&config, fixture(1)).expect("the room reopens once its owner dropped");
    }

    #[test]
    fn a_non_loopback_listen_address_is_refused() {
        let dir = scratch_dir("hosted-loopback");
        let mut config = config(&dir, "http://127.0.0.1:1/x");
        config.listen = "0.0.0.0:0".parse().expect("the wildcard address parses");
        assert!(
            matches!(HostedRoom::open(&config, fixture(1)), Err(AdapterError::Invalid(_))),
            "the socket has no admission step, so it stays on loopback"
        );
    }

    #[test]
    fn an_endpoint_error_names_the_variable_and_not_the_configured_url() {
        let dir = scratch_dir("hosted-redact");
        let config = config(&dir, "https://user:secret@example.test/cabinet/commit");
        let error = match HostedRoom::open(&config, fixture(1)) {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a TLS endpoint is refused"),
        };
        assert!(error.contains(CABINET_VAR), "the variable is named: {error}");
        assert!(!error.contains("secret"), "the configured URL's credentials are not echoed: {error}");
    }

    /// A queued publication is retried by the room's worker, not by a window frame: the
    /// forced-commit policy stops looking once the journal is empty, so the retry cadence (or the
    /// window asking for it) is what recovers a cabinet that was down.
    #[test]
    fn a_queued_publication_is_republished_by_the_room() {
        let (cabinet, seen) = cabinet_stub_answers(vec![(503, r#"{"error":"down"}"#), (200, r#"{"version":1,"etag":"etag-1"}"#)]);
        let dir = scratch_dir("hosted-retry");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");
        replica.submit(&edit_note("retry me", "owner")).expect("the room takes the edit");
        assert!(matches!(commit_answer(&mut replica), SaveAnswer::Refused(_)), "the first publication is refused and stays queued");
        assert!(replica.pending());

        replica.request_publish().expect("the window asks the room to publish again");
        assert!(wait_for(&mut replica, |replica| !replica.pending()), "the retry drained the queue");
        assert_eq!(seen.lock().expect("the stub's record opens").len(), 2, "one attempt per answer");
    }

    /// The Save does not run the cabinet's answer on the window's thread (1.27): a cabinet that
    /// takes its time holds neither the click nor the frame, and the receipt arrives later.
    #[test]
    fn a_slow_cabinet_does_not_hold_the_window() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the cabinet stub listens");
        let cabinet = listener.local_addr().expect("the stub has an address");
        let seen: std::sync::Arc<std::sync::Mutex<usize>> = std::sync::Arc::default();
        let recorded = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("the stub accepts");
            let _request = read_request(&mut stream);
            // The cabinet is slow but alive: the window must not wait for this sleep.
            std::thread::sleep(Duration::from_millis(500));
            *recorded.lock().expect("the stub's record opens") += 1;
            let body = r#"{"version":1,"etag":"etag-1"}"#;
            let response =
                format!("HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(response.as_bytes()).expect("the stub answers");
        });
        let dir = scratch_dir("hosted-slow-cabinet");
        let config = config(&dir, &format!("http://{cabinet}/cabinet/commit"));
        let room = HostedRoom::open(&config, fixture(1)).expect("the room opens");
        let mut replica = HostedReplica::new(room).expect("the window's replica binds to the room");
        replica.submit(&edit_note("slow", "owner")).expect("the room takes the edit");

        let asked = std::time::Instant::now();
        replica.request_commit().expect("the Save is queued");
        assert!(asked.elapsed() < Duration::from_millis(200), "the Save returns before the cabinet answers");

        // A window frame in between still runs: it reads the room's reports, not its network.
        replica.pump_at(0).expect("the window keeps drawing while the cabinet answers");
        assert!(wait_for(&mut replica, |replica| !replica.take_commits().is_empty()), "the receipt arrives on a later frame");
        assert_eq!(*seen.lock().expect("the stub's record opens"), 1, "the one publication reached the cabinet");
    }
}
