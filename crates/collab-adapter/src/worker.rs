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

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::Duration;

use crate::apply::AdapterError;
use crate::change::PdfChange;
use crate::commit::SaveAnswer;
use crate::host::PeerId;
use crate::hosted::HostedRoom;

/// How often the worker serves the socket without a request: a peer's frame arrives on a
/// non-blocking socket, so the loop must come back even when the window sends nothing.
const WORKER_TICK: Duration = Duration::from_millis(50);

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
    pub fn of(room: &HostedRoom) -> Self {
        Self {
            version: room.version(),
            pending: room.pending(),
            published: room.published(),
            conflict: room.conflict().map(str::to_owned),
            poisoned: room.poisoned().map(str::to_owned),
            peers: room.peers(),
        }
    }
}

/// The window's end of the room's thread: send a submission or a Save, take the answers back.
pub struct RoomWorker {
    commands: Sender<RoomCommand>,
    updates: Receiver<RoomUpdate>,
}

impl RoomWorker {
    /// Move `room` onto its thread. The room's socket and state were opened by the caller, so a
    /// bind or a taken room directory fails before a thread exists.
    pub fn spawn(room: HostedRoom) -> Result<Self, AdapterError> {
        let (commands, inbox) = mpsc::channel();
        let (outbox, updates) = mpsc::channel();
        std::thread::Builder::new()
            .name("pdfcraft-room".to_owned())
            .spawn(move || serve(room, inbox, outbox))
            .map_err(|error| AdapterError::Live(format!("the room's worker did not start: {error}")))?;
        Ok(Self { commands, updates })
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
fn serve(mut room: HostedRoom, commands: Receiver<RoomCommand>, updates: Sender<RoomUpdate>) {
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
        // Serve the socket, tick the forced-commit policy and retry a queued publication. This is
        // where the network runs; the window is not waiting on it.
        match room.pump_at(room.elapsed_ms()) {
            Ok(served) => {
                if let Some(answer) = served.committed {
                    let _ = updates.send(RoomUpdate::Published(answer));
                }
            }
            // A socket error ends this pass, not the room: the next tick serves again.
            Err(error) => {
                let _ = updates.send(RoomUpdate::Refused(error.to_string()));
            }
        }
        let accepted = room.take_accepted();
        if !accepted.is_empty() {
            let changes = accepted.into_iter().map(|(_, change)| change).collect();
            let _ = updates.send(RoomUpdate::Accepted(changes));
        }
        let status = RoomStatus::of(&room);
        if last.as_ref() != Some(&status) {
            last = Some(status.clone());
            let _ = updates.send(RoomUpdate::Status(status));
        }
        for update in deferred.drain(..) {
            let _ = updates.send(update);
        }
    }
}

/// One request. Returns whether the loop goes on.
fn handle(room: &mut HostedRoom, command: RoomCommand, updates: &Sender<RoomUpdate>, deferred: &mut Vec<RoomUpdate>) -> bool {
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
