//! The window's edit path over a room's worker, for both shells (increment 1.29).
//!
//! Increments 1.25–1.27 built this path for the desktop's hosted room: the window's own copy of
//! the room's document, an edit queued on the [`RoomWorker`](crate::RoomWorker) and applied at
//! once, a peer's change read off the worker and handed back as the edit that shows it, and the
//! commit lock's answer arriving on a later frame. The page bridge drives the same worker through
//! [`InlineRoom`](crate::InlineRoom); only the transport and the clock differ, so the whole path
//! lives here once and both shells wrap it.
//!
//! This module is target-agnostic: it reads the worker's reports and the engine, and it never
//! opens a socket, a file or a clock. A shell supplies the worker it holds (a thread's on the
//! desktop, an inline loop on the page) and the bytes the room starts from.

use std::collections::VecDeque;

use craft_live::Entry;
use pdfcraft_engine::Edit;

use crate::apply::{AdapterError, PdfAdapter};
use crate::change::PdfChange;
use crate::commit::SaveAnswer;
use crate::host::Served;
use crate::hub::DocSchema;
use crate::replica::{Replica, Step, Submitted, change_of, step_of, window_edit_of};
use crate::schema::PdfSchema;
use crate::view::PdfView;
use crate::worker::{RoomStatus, RoomUpdate, RoomWorker};

/// The window's own edit path through a room: the worker's handle, the window's copy of the room's
/// document, the local history and the answers the worker reported.
pub struct WorkerReplica {
    worker: RoomWorker,
    /// The window's copy of the room's document: an edit is mapped against it and applied at once.
    window: PdfAdapter,
    /// The document's name, kept so a rebased copy opens under the same name.
    file: String,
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
    history: Vec<Step>,
    redo: Vec<Step>,
}

impl WorkerReplica {
    /// Bind the window's copy to the worker it edits through. `bytes` is the room's document as
    /// the shell opened it (its committed base plus journal), and `status` is the room's state at
    /// that moment; both are read before the worker takes over, so no report is missed.
    pub fn new(worker: RoomWorker, file: &str, bytes: Vec<u8>, actor: impl Into<String>, status: RoomStatus) -> Result<Self, AdapterError> {
        let window = PdfAdapter::open(file, bytes)?;
        Ok(Self {
            worker,
            window,
            file: file.to_owned(),
            actor: actor.into(),
            next_name: 0,
            pending: Vec::new(),
            status,
            answers: VecDeque::new(),
            published: None,
            refusals: Vec::new(),
            history: Vec::new(),
            redo: Vec::new(),
        })
    }

    /// Replace this copy's document with a base the store compacted to (increment 1.43): a reader
    /// that fell behind opens the new bytes and starts its pending queue and history afresh, on the
    /// same room handle. The room's status moves to the base's version. Only a reader calls this;
    /// a writer never jumps over its own journal.
    pub fn rebase(&mut self, bytes: Vec<u8>, status: RoomStatus) -> Result<(), AdapterError> {
        let window = PdfAdapter::open(&self.file, bytes)?;
        self.window = window;
        self.status = status;
        self.pending.clear();
        self.answers.clear();
        self.published = None;
        self.refusals.clear();
        self.history.clear();
        self.redo.clear();
        Ok(())
    }

    /// The room's last reported state: version, queue, conflict and participants.
    pub fn status(&self) -> &RoomStatus {
        &self.status
    }

    /// File › Save: queue the room's commit lock and publication. The answer arrives on a later
    /// frame as [`take_commits`](Self::take_commits), so the click returns without waiting.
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

    /// The publications the room ran on its own since the last call.
    pub fn take_published(&mut self) -> Option<SaveAnswer> {
        self.published.take()
    }

    /// The submissions the room refused since the last call, with the reason it gave.
    pub fn take_refusals(&mut self) -> Vec<String> {
        std::mem::take(&mut self.refusals)
    }

    /// Read what the room reported since the last call. Nothing here waits: the transport, the
    /// journal and the publication are the worker's, this only takes its answers.
    pub fn pump(&mut self) -> Result<Served, AdapterError> {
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
        Ok(Served { handled, committed: None })
    }

    /// A name for a comment the window adds: the room addresses it by `/NM`, so this replica writes
    /// the one it will show.
    fn name(&mut self) -> String {
        let number = self.next_name;
        self.next_name = self.next_name.saturating_add(1);
        format!("{}-c{number}", self.actor)
    }

    /// Apply one change another tab accepted to this copy, with no submission: the reader tab's
    /// follow of the owner's journal (increment 1.37). The change is already the room's, so the
    /// window shows it and the local history does not take it.
    pub fn follow(&mut self, change: &PdfChange) -> Result<Option<Edit>, AdapterError> {
        self.receive_change(change)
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

/// The per-user undo of a whole-string change: the value it replaced. A whole-string room has no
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

impl Replica for WorkerReplica {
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
