//! The hosted room's worker: the loop that serves the socket, journals and publishes runs on its
//! own thread, so the window's frames never wait for a cabinet.
//!
//! Increments 1.24–1.26 drove the room from the window's frame: `HostedRoom::pump` served the
//! socket and, when a base waited, posted it to the cabinet; File › Save ran the commit lock and
//! the publication inside the click. A cabinet that answered slowly held the frame, and a Save
//! held the whole window until the answer arrived — the serial publication the #9753 review named
//! as the next transport step.
//!
//! [`RoomWorker`] moves that whole loop onto a thread: the socket, the journal, the commit lock
//! and the publication queue live there, and the window talks to them over two channels. Every
//! request is queued in the order the window made it, and the worker never waits on the window, so
//! the room's order is the window's order. Nothing the window calls reaches the network: a
//! submission is a channel send, a Save is a request whose answer arrives on a later frame.
//!
//! The window's own copy of the document is not duplicated here: [`HostedReplica`] keeps it and
//! applies each change it submits, so the edit is on screen at once; the room's answer, when it
//! refuses (a stopped journal, an edit the room's copy did not take), comes back as
//! [`RoomUpdate::Refused`] and the window shows it as a notice instead of a silent divergence.
//!
//! [`HostedReplica`]: crate::hosted::HostedReplica
//!
//! Increment 1.28 puts the browser's half under the same contract. A page has no thread to move
//! the loop to, so [`InlineRoom`] takes a [`HostedLoop`] — the page's [`BridgeRoom`] in the
//! browser, the desktop's [`HostedRoom`] on the socket — and the page's worker calls
//! [`InlineRoom::tick`](InlineRoom::tick) on its own clock. The requests, the answers and their
//! order are the ones [`RoomWorker`] carries, so the window's edit path is one code path on both
//! shells.
//!
//! [`BridgeRoom`]: crate::bridge::BridgeRoom
//! [`HostedRoom`]: crate::hosted::HostedRoom

#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::RecvTimeoutError;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use crate::apply::AdapterError;
use crate::change::PdfChange;
use crate::commit::SaveAnswer;
use crate::host::{PeerId, Served};
use crate::room::Accepted;

/// How often the worker serves the socket without a request: a peer's frame arrives on a
/// non-blocking socket, so the loop must come back even when the window sends nothing.
#[cfg(not(target_arch = "wasm32"))]
const WORKER_TICK: Duration = Duration::from_millis(50);

/// How often a hosted window retries a base its cabinet has not taken yet (the daemon's
/// publication-retry cadence, increment 1.26's follow-up). Shared by the desktop's room and the
/// page's, so both retry on the same interval.
pub const PUBLICATION_RETRY_MS: u64 = 5_000;

/// The room a worker drives. The desktop's socket room and the browser's page room both implement
/// it, so one command/update contract, one loop and one order serve both shells.
pub trait HostedLoop {
    /// Serve the transport and tick the forced-commit policy on the host's clock.
    fn pump_at(&mut self, now_ms: u64) -> Result<Served, AdapterError>;

    /// The clock a submission in flight carries. The desktop room reads its own; the page's room
    /// takes the clock of the last pump, because a browser has no monotonic timer to call.
    fn set_now(&mut self, now_ms: u64);

    /// Milliseconds since the room opened, on the host's clock.
    fn elapsed_ms(&self) -> u64;

    /// Accept one change the window itself made.
    fn submit_local(&mut self, actor: &str, change: PdfChange) -> Result<Accepted, AdapterError>;

    /// The changes peers submitted since the last call, oldest first.
    fn take_accepted(&mut self) -> Vec<(u64, PdfChange)>;

    /// Send a change the window itself accepted to every connected peer.
    fn broadcast(&mut self, version: u64, change: &PdfChange) -> Result<(), AdapterError>;

    /// The commit lock and the publication after it.
    fn commit_now(&mut self) -> SaveAnswer;

    /// Publish what the queue holds without a new commit.
    fn publish_now(&mut self) -> SaveAnswer;

    /// The room as the document stands now: the committed base plus the journal.
    fn base_bytes(&self) -> Result<Vec<u8>, AdapterError>;

    fn version(&self) -> u64;
    fn pending(&self) -> bool;
    fn published(&self) -> bool;
    fn conflict(&self) -> Option<&str>;
    fn poisoned(&self) -> Option<&str>;
    fn peers(&self) -> Vec<PeerId>;

    /// The room's state as the window reads it. Cheap: the loop's own counters, no I/O.
    fn status(&self) -> RoomStatus {
        RoomStatus {
            version: self.version(),
            pending: self.pending(),
            published: self.published(),
            conflict: self.conflict().map(str::to_owned),
            poisoned: self.poisoned().map(str::to_owned),
            peers: self.peers(),
        }
    }
}

/// One request the window makes of the room.
#[derive(Debug)]
enum RoomCommand {
    /// A change the window made, in the order it made them. Boxed so the queue's small commands
    /// (`Commit`, `Publish`, `Stop`) do not pay for a change body they never carry.
    Submit { actor: String, change: Box<PdfChange> },
    /// File › Save: the room's commit lock and the publication after it.
    Commit,
    /// Publish what the queue holds without a new commit: the window's retry, where the room's
    /// own cadence is not waited for.
    Publish,
    /// The window dropped the room: the thread ends after the current tick.
    Stop,
}

/// What the room tells the window on a later frame.
#[derive(Debug)]
pub enum RoomUpdate {
    /// The room's state after a tick, sent only when it changed, so the window's notices are not
    /// repeated once per frame.
    Status(RoomStatus),
    /// Changes peers submitted, oldest first, in the room's order.
    Accepted(Vec<PdfChange>),
    /// A publication the room ran without being asked: a forced commit or the retry cadence.
    Published(SaveAnswer),
    /// The answer to a [`RoomCommand::Commit`], with the room's base at that moment.
    Committed { answer: SaveAnswer, base: Option<Vec<u8>> },
    /// A submission the room refused after the window had already applied it.
    Refused(String),
}

/// The room's state as the window reads it without asking the room: the version, the queue, the
/// conflict surface and the participants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomStatus {
    pub version: u64,
    pub pending: bool,
    pub published: bool,
    pub conflict: Option<String>,
    pub poisoned: Option<String>,
    pub peers: Vec<PeerId>,
}

impl RoomStatus {
    /// Read a room's state. Cheap: no I/O, only the loop's own counters.
    pub fn of(room: &impl HostedLoop) -> Self {
        room.status()
    }
}

/// The window's end of the room: send a submission or a Save, take the answers back. The room
/// behind it is a thread ([`RoomWorker::spawn`]) or a loop the caller ticks ([`InlineRoom`]).
pub struct RoomWorker {
    commands: Sender<RoomCommand>,
    updates: Receiver<RoomUpdate>,
}

impl RoomWorker {
    /// Move `room` onto its thread. The room's socket and state were opened by the caller, so a
    /// bind or a taken room directory fails before a thread exists.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn spawn<L: HostedLoop + Send + 'static>(room: L) -> Result<Self, AdapterError> {
        let (commands, inbox) = mpsc::channel();
        let (outbox, updates) = mpsc::channel();
        std::thread::Builder::new()
            .name("pdfcraft-room".to_owned())
            .spawn(move || serve(room, inbox, outbox))
            .map_err(|error| AdapterError::Live(format!("the room's worker did not start: {error}")))?;
        Ok(Self { commands, updates })
    }

    /// The window's end of a loop the caller drives ([`InlineRoom`]).
    fn pair() -> (Self, Receiver<RoomCommand>, Sender<RoomUpdate>) {
        let (commands, inbox) = mpsc::channel();
        let (outbox, updates) = mpsc::channel();
        (Self { commands, updates }, inbox, outbox)
    }

    /// Queue one change the window made. It is applied to the room's replica in the order this
    /// was called; an error means the room's thread is gone.
    pub fn submit(&self, actor: &str, change: PdfChange) -> Result<(), AdapterError> {
        self.commands.send(RoomCommand::Submit { actor: actor.to_owned(), change: Box::new(change) }).map_err(|_| stopped())
    }

    /// Queue File › Save: the room's commit lock and the publication after it.
    pub fn commit(&self) -> Result<(), AdapterError> {
        self.commands.send(RoomCommand::Commit).map_err(|_| stopped())
    }

    /// Queue a publication of what the queue already holds, with no new commit.
    pub fn publish(&self) -> Result<(), AdapterError> {
        self.commands.send(RoomCommand::Publish).map_err(|_| stopped())
    }

    /// Take every update that has arrived, without waiting. A disconnected room after some
    /// updates hands those over first and reports the disconnection on the next call.
    pub fn drain(&self) -> Result<Vec<RoomUpdate>, AdapterError> {
        let mut updates = Vec::new();
        loop {
            match self.updates.try_recv() {
                Ok(update) => updates.push(update),
                Err(TryRecvError::Empty) => return Ok(updates),
                Err(TryRecvError::Disconnected) if updates.is_empty() => return Err(stopped()),
                Err(TryRecvError::Disconnected) => return Ok(updates),
            }
        }
    }
}

impl Drop for RoomWorker {
    fn drop(&mut self) {
        // The worker may be publishing: the stop is read after that answer, and the room's own
        // state is already on disk, so nothing is lost by ending the thread here.
        let _ = self.commands.send(RoomCommand::Stop);
    }
}

fn stopped() -> AdapterError {
    AdapterError::Live("the room's worker stopped".to_owned())
}

/// The room's loop: a command, then one pass over the socket and the clock, then the state.
#[cfg(not(target_arch = "wasm32"))]
fn serve<L: HostedLoop>(mut room: L, commands: Receiver<RoomCommand>, updates: Sender<RoomUpdate>) {
    let mut last: Option<RoomStatus> = None;
    // Answers that describe the state a tick produced are sent after its status, so a window that
    // reads the answer also reads the version, the queue and the conflict it produced.
    let mut deferred: Vec<RoomUpdate> = Vec::new();
    loop {
        // Wait for a request, but never longer than one tick: a peer's frame has no channel.
        let command = match commands.recv_timeout(WORKER_TICK) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let mut stop = command.is_some_and(|command| !handle(&mut room, command, &updates, &mut deferred));
        // Requests that queued while the previous one ran are applied before the socket pass, so
        // the window's own order survives a slow publication.
        while !stop {
            match commands.try_recv() {
                Ok(command) => stop = !handle(&mut room, command, &updates, &mut deferred),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    stop = true;
                    break;
                }
            }
        }
        if stop {
            break;
        }
        let now = room.elapsed_ms();
        pass(&mut room, now, &updates, &mut last, &mut deferred);
    }
}

/// The same loop without a thread. A browser has no thread to move the room to, so its worker —
/// a web worker, or the page itself — calls [`tick`](Self::tick) on its own clock with the
/// requests in the same order [`RoomWorker`] takes them. The answers arrive through the same
/// [`RoomWorker`], so the window's edit path does not know which shell it runs on.
pub struct InlineRoom<L: HostedLoop> {
    room: L,
    commands: Receiver<RoomCommand>,
    updates: Sender<RoomUpdate>,
    last: Option<RoomStatus>,
    deferred: Vec<RoomUpdate>,
    /// The window dropped the room, or the page ended: later ticks do nothing.
    stopped: bool,
}

impl<L: HostedLoop> InlineRoom<L> {
    /// The room and the window's end of it. The caller drives the room with [`tick`](Self::tick);
    /// the handle it returns is the one a hosted window already knows.
    pub fn new(room: L) -> (Self, RoomWorker) {
        let (worker, commands, updates) = RoomWorker::pair();
        (Self { room, commands, updates, last: None, deferred: Vec::new(), stopped: false }, worker)
    }

    /// One pass: the queued requests in order, then the transport and the clock, then the state.
    /// An empty tick serves the bridge's frames and ticks the policy, exactly as one worker tick.
    pub fn tick(&mut self, now_ms: u64) -> Result<(), AdapterError> {
        if self.stopped {
            return Ok(());
        }
        self.room.set_now(now_ms);
        let mut stop = false;
        while !stop {
            match self.commands.try_recv() {
                Ok(command) => stop = !handle(&mut self.room, command, &self.updates, &mut self.deferred),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => stop = true,
            }
        }
        if stop {
            self.stopped = true;
            return Ok(());
        }
        pass(&mut self.room, now_ms, &self.updates, &mut self.last, &mut self.deferred);
        Ok(())
    }

    /// The room, for a page that reads its own state without the handle.
    pub fn room(&self) -> &L {
        &self.room
    }

    /// The room mutably, so a page can attach a participant to its bridge between ticks.
    pub fn room_mut(&mut self) -> &mut L {
        &mut self.room
    }
}

/// One pass after the requests: the transport, the forced-commit tick, the accepted changes, the
/// status when it changed, and the answers that describe that state.
fn pass<L: HostedLoop>(room: &mut L, now_ms: u64, updates: &Sender<RoomUpdate>, last: &mut Option<RoomStatus>, deferred: &mut Vec<RoomUpdate>) {
    match room.pump_at(now_ms) {
        Ok(served) => {
            if let Some(answer) = served.committed {
                let _ = updates.send(RoomUpdate::Published(answer));
            }
        }
        // A transport error ends this pass, not the room: the next tick serves again.
        Err(error) => {
            let _ = updates.send(RoomUpdate::Refused(error.to_string()));
        }
    }
    let accepted = room.take_accepted();
    if !accepted.is_empty() {
        let changes = accepted.into_iter().map(|(_, change)| change).collect();
        let _ = updates.send(RoomUpdate::Accepted(changes));
    }
    let status = room.status();
    if last.as_ref() != Some(&status) {
        *last = Some(status.clone());
        let _ = updates.send(RoomUpdate::Status(status));
    }
    for update in deferred.drain(..) {
        let _ = updates.send(update);
    }
}

/// One request. Returns whether the loop goes on.
fn handle<L: HostedLoop>(room: &mut L, command: RoomCommand, updates: &Sender<RoomUpdate>, deferred: &mut Vec<RoomUpdate>) -> bool {
    match command {
        RoomCommand::Submit { actor, change } => match room.submit_local(&actor, *change) {
            Ok(accepted) => {
                // The host is not a peer: its own accepted change has no answer to travel on, so
                // it is broadcast explicitly, as 1.25 did on the window's thread.
                let _ = room.broadcast(accepted.version, &accepted.change);
                if let Some(answer) = accepted.published {
                    let _ = updates.send(RoomUpdate::Published(answer));
                }
            }
            Err(error) => {
                let _ = updates.send(RoomUpdate::Refused(error.to_string()));
            }
        },
        RoomCommand::Commit => {
            let answer = room.commit_now();
            // The base the window marks the document saved at is the room's, not the window's
            // build; `Idle` still carries it, so an already-published room saves the same bytes.
            let base = room.base_bytes().ok();
            deferred.push(RoomUpdate::Committed { answer, base });
        }
        RoomCommand::Publish => deferred.push(RoomUpdate::Published(room.publish_now())),
        RoomCommand::Stop => return false,
    }
    true
}
