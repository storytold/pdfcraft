use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use craft::dialogs::save::{SaveDocument, SaveStep};
use craft::host::{FileFilter, WriteIntent};
#[cfg(target_arch = "wasm32")]
use craft::host::{PickId, PickRequest, Picked};
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::dialog::{DialogId, PromptChoice, StandardPrompt};
use pdfcraft_collab_adapter::SaveAnswer;
use pdfcraft_engine::DocId;

use super::PdfCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use super::SaveTarget;

/// Where a save writes, on the web. The desktop's is the framework save flow's
/// (`craft::dialogs::save::SaveTarget`); craft-dialogs builds only natively (rfd's blocking panels,
/// threads), so the web keeps the same three answers here.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SaveTarget {
    /// File › Save: the document's own file; asks for one when it has none.
    InPlace,
    /// File › Save As: always asks; the document takes the new file.
    As,
    /// File › Save a Copy: always asks; the document keeps its own file.
    Copy,
}

/// A web save the browser's save picker holds ([`craft::host::Files::save`]): the bytes went with the
/// request, so the answer only says where they ended up.
#[cfg(target_arch = "wasm32")]
struct BrowserSave {
    ticket: PickId,
    snapshot: DeliverySnapshot,
}

#[cfg(any(target_arch = "wasm32", test))]
struct DeliverySnapshot {
    id: DocId,
    generation: u64,
    reload_generation: u64,
    base: Arc<Vec<u8>>,
    bytes: Arc<Vec<u8>>,
    redactions: usize,
    redaction_lineage: Arc<Vec<u64>>,
}

/// What Save says, in the UI language, as it opens the picker for an email attachment's temporary
/// copy ([`craft::dialogs::save::is_mail_temp_copy`]), so asking where to save is not mistaken
/// for Save As (#10241).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn mail_copy_notice() -> String {
    tl!("This file is a temporary copy of an email attachment and could be lost. Choose where to save it.").to_string()
}

/// What runs once a save has ended one way or the other, given the context of the pass it ends on.
type SaveThen = Box<dyn FnOnce(&mut PdfCraftApp, &egui::Context)>;

/// A hosted window's Save waiting for the room's worker (increment 1.27): the click queued the
/// commit and returned, and its answer finishes the save on a later frame. The view index names
/// the room whose answer completes it, in the order the requests were made.
#[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
pub(crate) struct HostedSave {
    pub(crate) view: usize,
    pub(crate) id: DocId,
    pub(crate) name: String,
    pub(crate) after: SaveThen,
    pub(crate) failed: SaveThen,
}

/// A page room's Save waiting for its inline loop (increment 1.29), or a page client's waiting
/// for the daemon's publication frame (increment 1.32): the click queued the commit and returned,
/// and its answer finishes the save on a later frame. The view index names the room whose answer
/// completes it, in the order the requests were made.
#[cfg(feature = "collab")]
pub(crate) struct PageSave {
    pub(crate) view: usize,
    pub(crate) id: DocId,
    pub(crate) name: String,
    pub(crate) after: SaveThen,
    pub(crate) failed: SaveThen,
}

/// A session's Save waiting for an asynchronous cabinet (increment 1.34): the page's `fetch`
/// took the base and answers on a later frame. The bytes are the base that is queued, so a receipt
/// marks the document saved at exactly what the cabinet took. The cabinet link exists without the
/// `collab` feature, so this does too.
pub(crate) struct SessionSavePending {
    pub(crate) view: usize,
    pub(crate) id: DocId,
    pub(crate) name: String,
    pub(crate) bytes: Arc<Vec<u8>>,
    pub(crate) after: SaveThen,
    pub(crate) failed: SaveThen,
}

/// A save held back by [`Dialog::LockSignatures`](crate::Dialog::LockSignatures) (#2149).
pub struct PendingLock {
    pub id: DocId,
    target: SaveTarget,
    /// What was to run once the document is written (close its tab, quit).
    after: SaveThen,
    /// What runs when the save does not happen after all.
    // PLAN: a cancelled Lock signatures dialog drops this without running it (`dialogs.rs`, pdf-hub-w2): run it there
    failed: SaveThen,
}

/// The save under way. The framework's save flow runs one at a time, so one slot holds what the
/// request needs across the passes its picker or changed-on-disk question takes.
pub struct PendingSave {
    key: DocId,
    /// What runs once the document is written (close its tab, quit); never when the save fails
    /// or is cancelled.
    after: Option<SaveThen>,
    /// What runs when the save is cancelled, does not start or fails (a close that waited on it
    /// stops); never when it succeeds.
    failed: Option<SaveThen>,
    /// Whether the content held applied redactions, and whether it restored saved ones, when the
    /// save proposed its name: a change while the picker was open makes that name wrong.
    // PLAN: the decision names `(usize, usize)` counts; the rule compares these two facts, as the old continuation did (`save.rs:112-113`), so a further Apply alone does not ask again
    // The web asks nothing between the name and the write: its bytes go with the picker.
    #[cfg(not(target_arch = "wasm32"))]
    redactions: (bool, bool),
    /// The changed-on-disk question on screen, answered in [`PdfCraftApp::save_flow_pass`].
    #[cfg(not(target_arch = "wasm32"))]
    prompt: Option<DialogId>,
    /// The browser's save picker, on the web.
    #[cfg(target_arch = "wasm32")]
    browser: Option<BrowserSave>,
}

impl PendingSave {
    /// The changed-on-disk question is on screen or answered and not yet taken: the document must
    /// stay the version the user was asked about until the save takes the answer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn asking(&self) -> bool {
        self.prompt.is_some()
    }
}

impl PdfCraftApp {
    /// Save the active document. Returns `true` if it was written.
    pub fn save_active(&mut self, ctx: &egui::Context, target: SaveTarget) -> bool {
        match self.active {
            Some(i) => self.save_view(ctx, i, target),
            None => false,
        }
    }

    /// Save the document shown in tab `index`. Returns `true` if it was written now. When it has
    /// to ask (where to save, or whether to replace a file changed on disk) it returns `false`
    /// and saves on a later pass, once the user has answered.
    pub fn save_view(&mut self, ctx: &egui::Context, index: usize, target: SaveTarget) -> bool {
        self.save_then(ctx, index, target, |_, _| {}, |_, _| {})
    }

    /// [`Self::save_view`], then `after` once the document is written: now, or on a later pass
    /// when the user had to answer first. `after` never runs when the save fails or is cancelled;
    /// `failed` runs then, and when the save cannot start, and never otherwise.
    // PLAN: `editing/close.rs:160` (pdf-shell-w15) passes the new `failed` argument
    pub(crate) fn save_then(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        target: SaveTarget,
        after: impl FnOnce(&mut Self, &egui::Context) + 'static,
        failed: impl FnOnce(&mut Self, &egui::Context) + 'static,
    ) -> bool {
        // What's typed in a field is part of what's saved (#166).
        if let Some(id) = self.views.get(index).map(|v| v.id)
            && !self.commit_typing_in(ctx, id)
        {
            failed(self, ctx);
            return false;
        }
        let Some(id) = self.views.get(index).map(|v| v.id) else {
            failed(self, ctx);
            return false;
        };
        // A signature just placed with Fill & Sign is a removable comment unless it is flattened:
        // ask once whether to lock it into the page (#2149). Only while a Fill & Sign mark is still
        // there (undo may have taken it away), and never on a digitally signed document: locking
        // changes page content in an update, which validators report as a change after signing.
        let still_marked = self.session.get(id).is_some_and(|d| d.info.annotations.iter().any(|a| a.fill_sign));
        let signed = self.session.get(id).is_some_and(|d| d.is_signed());
        let answered = self.lock_answered.take() == Some(id);
        if self.ask_to_lock_signatures
            && !self.flatten_fill_sign_on_save
            && self.placed_signatures.contains(&id)
            && still_marked
            && !signed
            && !answered
        {
            crate::dialogs::signature::ask_lock(self, PendingLock { id, target, after: Box::new(after), failed: Box::new(failed) });
            return false;
        }
        let Some(doc) = self.session.get(id) else {
            failed(self, ctx);
            return false;
        };
        let (name, path, saved) = (doc.name.clone(), doc.path.clone(), doc.file_bytes());
        // After Apply redactions, Save asks where and proposes the name with `_Redacted`.
        let redacted = self.views.get(index).is_some_and(|v| v.redactions_applied > 0);
        let not_delivered = self.views.get(index).is_some_and(|v| v.redactions_applied > v.redactions_downloaded);
        let name = if redacted { pdfcraft_engine::redacted_file_name(&name) } else { name };
        // Undo past a saved Apply redactions brings back content that the file on disk has
        // redacted: ask where instead of writing it over that file.
        let unredacted = self.views.get(index).is_some_and(|v| restores_saved_redactions(v, self.session.get(v.id)));
        // The restored content is not a redacted copy: propose the name without `_Redacted`, so
        // the dialog's default is not the redacted file.
        let name = if unredacted && !redacted { unredacted_file_name(&name) } else { name };
        // A path read back from a recovery sidecar is not written until a save confirms it:
        // anyone who can write the recovery folder can name any file there (#3923). An email
        // attachment's temporary copy asks too: that is the flow's own rule, and
        // `start_save` says why (#10241).
        let target = if not_delivered || unredacted || self.recovered_paths.contains(&id) { SaveTarget::As } else { target };
        // File › Save in a window that hosts a room is the room's own commit (increment 1.26): the
        // room loop's commit lock writes the base, clears the journal and publishes it, so the
        // version every peer and the cabinet hold is one state. A refusal keeps the room dirty and
        // never falls back to writing a file. Save As and Save a Copy stay ordinary saves, and so
        // does a document without a hosted room.
        #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
        if target == SaveTarget::InPlace && self.views.get(index).is_some_and(|view| view.hosted_room().is_some()) {
            return self.request_hosted_save(ctx, index, id, after, failed);
        }
        // File › Save in a window that serves a page room is the room's own commit (increment
        // 1.29): the page's inline loop runs the commit lock, clears the journal and queues the
        // base for the cabinet, so Save and a participant's commit cannot produce two versions. A
        // refusal keeps the room dirty and never falls back to writing a file; Save As and Save a
        // Copy stay ordinary saves.
        #[cfg(feature = "collab")]
        if target == SaveTarget::InPlace && self.views.get(index).is_some_and(|view| view.page_room().is_some()) {
            return self.request_page_save(ctx, index, id, after, failed);
        }
        // File › Save in a window that follows a room somebody else hosts is that room's commit
        // (increment 1.32): the client sends the commit and the daemon's publication answers on a
        // later frame. A viewer may not commit, and a refusal never falls back to writing a file.
        #[cfg(feature = "collab")]
        if target == SaveTarget::InPlace && self.views.get(index).is_some_and(|view| view.client_room().is_some()) {
            return self.request_client_save(ctx, index, id, after, failed);
        }
        // A hosted session's Save is the cabinet's commit, not a file write: the room owns the
        // stored copy, and a version written beside it would leave the room's marker on the
        // previous file. Save As and Save a Copy stay ordinary saves, and a refusal keeps the
        // room dirty (the document is not marked saved).
        if target == SaveTarget::InPlace && self.views.get(index).is_some_and(|view| view.session_save.is_some()) {
            return self.commit_session_base(ctx, index, id, after, failed);
        }
        let pending = PendingSave {
            key: id,
            after: Some(Box::new(after)),
            failed: Some(Box::new(failed)),
            #[cfg(not(target_arch = "wasm32"))]
            redactions: (redacted, unredacted),
            #[cfg(not(target_arch = "wasm32"))]
            prompt: None,
            #[cfg(target_arch = "wasm32")]
            browser: None,
        };
        self.start_save(ctx, pending, name, path, saved, target)
    }

    /// Hands the save to the framework's save flow: the picker, the changed-on-disk question, then the write.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_save(
        &mut self,
        ctx: &egui::Context,
        mut pending: PendingSave,
        name: String,
        path: Option<String>,
        saved: Arc<Vec<u8>>,
        target: SaveTarget,
    ) -> bool {
        let path = path.map(PathBuf::from);
        // The flow sends Save of an email attachment's temporary copy to the picker without
        // saying why (its own rule): say it here, or it looks like Save As for no reason (#10241).
        let mail_copy = target == SaveTarget::InPlace && path.as_deref().is_some_and(craft::dialogs::save::is_mail_temp_copy);
        let document = SaveDocument {
            key: pending.key,
            name,
            path,
            extension: "pdf".into(),
            filters: vec![FileFilter::new("PDF", &["pdf"])],
            purpose: if target == SaveTarget::As { crate::confined_files::SAVE_AS_PURPOSE } else { "document" }.into(),
            saved: Some(saved),
            // The picker starts where the save flow's rule puts it, as before.
            directory: None,
        };
        let step = self.save_flow.start(self.host.files(), &self.watch, document, target);
        if step == SaveStep::Busy {
            self.notify_tr("Finish the save in progress before starting another.");
            if let Some(failed) = pending.failed.take() {
                failed(self, ctx);
            }
            return false;
        }
        if mail_copy && step == SaveStep::Picking {
            self.notify(mail_copy_notice());
        }
        self.pending_save = Some(pending);
        self.run_save_step(ctx, step)
    }

    /// The web's save: the document's own file goes to the page or the downloads now; anything else
    /// is written through the browser's save picker ([`craft::host::Files::save`], the platform's
    /// BrowserFiles), which falls back to a download, and answers on a later pass
    /// ([`Self::save_flow_pass`]). Nothing on the page can change behind the app's back, so there is
    /// no changed-on-disk question.
    #[cfg(target_arch = "wasm32")]
    fn start_save(
        &mut self,
        ctx: &egui::Context,
        mut pending: PendingSave,
        name: String,
        path: Option<String>,
        _saved: Arc<Vec<u8>>,
        target: SaveTarget,
    ) -> bool {
        let id = pending.key;
        if self.pending_save.is_some() {
            self.notify_tr("Finish the save in progress before starting another.");
            if let Some(failed) = pending.failed.take() {
                failed(self, ctx);
            }
            return false;
        }
        if let Some(saved) = self.save_to_host(ctx, id, &name, target) {
            let then = if saved { pending.after.take() } else { pending.failed.take() };
            if let Some(then) = then {
                then(self, ctx);
            }
            return saved;
        }
        if target == SaveTarget::InPlace
            && let Some(path) = path
        {
            let saved = self.save_doc_to(ctx, id, Path::new(&path), target);
            let then = if saved { pending.after.take() } else { pending.failed.take() };
            if let Some(then) = then {
                then(self, ctx);
            }
            return saved;
        }
        let Some((_, bytes)) = self.document_bytes(ctx, id, target, None) else {
            if let Some(failed) = pending.failed.take() {
                failed(self, ctx);
            }
            return false;
        };
        let file_name = if name.to_ascii_lowercase().ends_with(".pdf") { name } else { format!("{name}.pdf") };
        let mut request = PickRequest::save("document").file_name(file_name).suggested_extension("pdf");
        request.filters = vec![FileFilter::new("PDF", &["pdf"])];
        let Some(snapshot) = self.delivery_snapshot(id, bytes) else {
            if let Some(failed) = pending.failed.take() {
                failed(self, ctx);
            }
            return false;
        };
        let ticket = self.host.files().save(request, snapshot.bytes.to_vec());
        pending.browser = Some(BrowserSave { ticket, snapshot });
        self.pending_save = Some(pending);
        false
    }

    /// Deliver through a connected embedding page; `None` leaves an unhosted save to the picker.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(super) fn save_to_host(&mut self, ctx: &egui::Context, id: DocId, name: &str, target: SaveTarget) -> Option<bool> {
        self.host_save.as_ref()?;
        let Some((_, bytes)) = self.document_bytes(ctx, id, target, None) else { return Some(false) };
        let snapshot = if target == SaveTarget::Copy { None } else { self.delivery_snapshot(id, bytes.clone()) };
        if target != SaveTarget::Copy && snapshot.is_none() {
            return Some(false);
        }
        let result = self.host_save.as_ref()?(name, &bytes, target != SaveTarget::InPlace);
        match (result, snapshot) {
            (Ok(()), None) => Some(true),
            (Ok(()), Some(snapshot)) => Some(self.finish_delivery(ctx, snapshot, None)),
            (Err(e), _) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", name), ("e", &e)]);
                Some(false)
            }
        }
    }

    /// The hosted session's Save: publish the document's bytes as the cabinet's next version.
    ///
    /// The commit lock and the publication queue are the [`SessionSave`](pdfcraft_collab_adapter::SessionSave)'s
    /// (one caller publishes a file's base at a time, and a retryable failure stays queued for
    /// [`Self::retry_session_save`]). An accepted commit marks the document saved at those bytes;
    /// a refusal leaves the room dirty and is what `failed` sees, so a close that waited on this
    /// save does not close the tab. `after` runs only when the cabinet took the base.
    fn commit_session_base(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        id: DocId,
        after: impl FnOnce(&mut Self, &egui::Context) + 'static,
        failed: impl FnOnce(&mut Self, &egui::Context) + 'static,
    ) -> bool {
        // The base is the room's replica when the app's edit path joined the session: it carries
        // the edits of every participant, which this window's build does not. A document without
        // one keeps the window's build, exactly as increment 1.13 left it.
        let room = self.views.get(index).and_then(|view| match view.replica.as_ref() {
            Some(replica) => Some(replica.base()),
            None => view.room_base.as_ref().map(|base| base.base()),
        });
        let room = match room {
            Some(Ok(bytes)) => Some(Arc::new(bytes)),
            Some(Err(error)) => {
                // A replica that cannot write its bytes is a refusal: the cabinet's copy must be
                // the room's, so Save never falls back to the window's build.
                self.notify_error(error);
                failed(self, ctx);
                return false;
            }
            None => None,
        };
        let (name, bytes) = match room {
            Some(bytes) => {
                let Some(name) = self.session.get(id).map(|document| document.name.clone()) else {
                    failed(self, ctx);
                    return false;
                };
                (name, bytes)
            }
            None => {
                let Some((name, bytes)) = self.document_bytes(ctx, id, SaveTarget::InPlace, None) else {
                    failed(self, ctx);
                    return false;
                };
                (name, bytes)
            }
        };
        let answer = {
            let Some(save) = self.views.get_mut(index).and_then(|view| view.session_save.as_mut()) else {
                failed(self, ctx);
                return false;
            };
            save.save(bytes.as_ref().clone())
        };
        match answer {
            SaveAnswer::Committed(committed) => {
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = None;
                    view.save_ticks = 0;
                }
                if !self.finish_save(ctx, id, bytes, None) {
                    failed(self, ctx);
                    return false;
                }
                self.notify(format!("Committed {name} as version {}", committed.version));
                after(self, ctx);
                true
            }
            SaveAnswer::Refused(error) => {
                // The room stays dirty: the base did not reach the cabinet. A stale etag is the
                // save conflict the interface shows; an unreachable cabinet stays queued.
                let conflict = matches!(&error, pdfcraft_collab_adapter::AdapterError::Conflict(_)).then(|| error.to_string());
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = conflict;
                }
                self.notify_fmt("Couldn't publish {name}: {e}", &[("name", &name), ("e", &error.to_string())]);
                failed(self, ctx);
                false
            }
            // The transport (the page's `fetch`, increment 1.34) took the base and answers on a
            // later frame: the document stays dirty and `retry_session_save` finishes this Save
            // when the receipt or the refusal arrives.
            SaveAnswer::Pending => {
                let save = SessionSavePending { view: index, id, name, bytes, after: Box::new(after), failed: Box::new(failed) };
                self.session_saves.push(save);
                ctx.request_repaint();
                false
            }
            SaveAnswer::Idle => false,
        }
    }

    /// The hosted window's Save (increments 1.26–1.27): the room this window serves commits
    /// itself, in the room's worker.
    ///
    /// The room's replica is the base — every participant's edits, which this window's build does
    /// not carry — and the room loop's commit lock, journal and publication queue are the ones a
    /// peer's commit uses, so Save and a forced commit cannot produce two versions. The request is
    /// queued on the worker and returns at once: the cabinet's answer (a receipt, `Idle`, or a
    /// refusal) arrives on a later frame and [`Self::finish_hosted_save`] runs `after` or `failed`
    /// then. Until the receipt the document stays dirty, so a close that waited on this save does
    /// not close the tab, and a refusal never writes a file beside the cabinet's copy.
    #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
    fn request_hosted_save(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        id: DocId,
        after: impl FnOnce(&mut Self, &egui::Context) + 'static,
        failed: impl FnOnce(&mut Self, &egui::Context) + 'static,
    ) -> bool {
        let Some(name) = self.session.get(id).map(|document| document.name.clone()) else {
            failed(self, ctx);
            return false;
        };
        let queued = match self.views.get_mut(index).and_then(|view| view.hosted.as_mut()) {
            Some(room) => room.request_commit().is_ok(),
            None => false,
        };
        if !queued {
            self.notify_tr("The room's Save could not start.");
            failed(self, ctx);
            return false;
        }
        self.hosted_saves.push(HostedSave { view: index, id, name, after: Box::new(after), failed: Box::new(failed) });
        // The worker runs the commit and the publication; the window keeps drawing.
        ctx.request_repaint();
        // The click did not write anything yet: the answer finishes the save on a later frame.
        false
    }

    /// A hosted Save's answer, read on a later frame (increment 1.27): the room committed and
    /// published the base, answered `Idle` (the cabinet already held it), or refused. Runs the
    /// pending save's continuation, exactly as the synchronous 1.26 path did.
    #[cfg(all(feature = "collab", not(target_arch = "wasm32")))]
    pub(crate) fn finish_hosted_save(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        answer: pdfcraft_collab_adapter::SaveAnswer,
        base: Option<Vec<u8>>,
    ) {
        let Some(position) = self.hosted_saves.iter().position(|save| save.view == index) else { return };
        let save = self.hosted_saves.remove(position);
        // The transport took the base and has not answered yet (a page's `fetch`): the save keeps
        // its place for the receipt.
        if matches!(answer, pdfcraft_collab_adapter::SaveAnswer::Pending) {
            self.hosted_saves.insert(position, save);
            return;
        }
        // A tab discarded while its Save waited (Don't save) has no document to mark: the answer
        // ends there.
        if self.session.get(save.id).is_none() {
            return;
        }
        let published = self.views.get(index).and_then(|view| view.hosted.as_ref()).is_some_and(pdfcraft_collab_adapter::HostedReplica::published);
        let id = save.id;
        let finish = |app: &mut Self, bytes: Vec<u8>| app.finish_save(ctx, id, Arc::new(bytes), None);
        match answer {
            pdfcraft_collab_adapter::SaveAnswer::Committed(committed) => {
                let Some(bytes) = base else {
                    self.notify_error("the room committed but its base could not be read");
                    (save.failed)(self, ctx);
                    return;
                };
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = None;
                    view.save_ticks = 0;
                }
                if !finish(self, bytes) {
                    (save.failed)(self, ctx);
                    return;
                }
                self.notify(format!("Committed {} as version {}", save.name, committed.version));
                (save.after)(self, ctx);
            }
            pdfcraft_collab_adapter::SaveAnswer::Refused(error) => {
                // The room stays dirty: the base did not reach the cabinet and stays queued for
                // the room's retry. A stale etag is the save conflict the interface shows.
                let conflict = matches!(&error, pdfcraft_collab_adapter::AdapterError::Conflict(_)).then(|| error.to_string());
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = conflict;
                }
                self.notify_fmt("Couldn't publish {name}: {e}", &[("name", &save.name), ("e", &error.to_string())]);
                (save.failed)(self, ctx);
            }
            // Nothing new to publish. If the cabinet already holds the room's base, the document
            // is saved at these bytes. A room the cabinet has never taken has no base to publish
            // without an edit (its first base is version 1), so the Save is refused rather than
            // staged as saved.
            pdfcraft_collab_adapter::SaveAnswer::Idle => {
                let Some(bytes) = base else {
                    self.notify_tr("There is nothing new to publish: make a change before saving this room.");
                    (save.failed)(self, ctx);
                    return;
                };
                if !published {
                    self.notify_tr("There is nothing new to publish: make a change before saving this room.");
                    (save.failed)(self, ctx);
                    return;
                }
                if !finish(self, bytes) {
                    (save.failed)(self, ctx);
                    return;
                }
                (save.after)(self, ctx);
            }
            // Returned before the match: a transport that still holds the base keeps the save.
            pdfcraft_collab_adapter::SaveAnswer::Pending => {}
        }
    }

    /// The page room's Save (increment 1.29): the page's inline loop runs the commit lock, and the
    /// answer arrives on a later tick, exactly as the desktop's worker does. The click queues the
    /// request and returns; [`Self::finish_page_save`] runs the continuation when the receipt,
    /// `Idle` or a refusal arrives. Until then the document stays dirty, and a refusal never
    /// writes a file beside the cabinet's copy.
    #[cfg(feature = "collab")]
    fn request_page_save(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        id: DocId,
        after: impl FnOnce(&mut Self, &egui::Context) + 'static,
        failed: impl FnOnce(&mut Self, &egui::Context) + 'static,
    ) -> bool {
        let Some(name) = self.session.get(id).map(|document| document.name.clone()) else {
            failed(self, ctx);
            return false;
        };
        let queued = match self.views.get_mut(index).and_then(|view| view.page.as_mut()) {
            Some(room) => room.request_commit().is_ok(),
            None => false,
        };
        if !queued {
            self.notify_tr("The room's Save could not start.");
            failed(self, ctx);
            return false;
        }
        self.page_saves.push(PageSave { view: index, id, name, after: Box::new(after), failed: Box::new(failed) });
        ctx.request_repaint();
        // The click did not write anything yet: the answer finishes the save on a later frame.
        false
    }

    /// The page client's Save (increment 1.32): the client writes the commit and the daemon's
    /// publication answer arrives on a later frame, exactly as a page room's commit does. A viewer
    /// may not commit; the click says so and never falls back to writing a file.
    #[cfg(feature = "collab")]
    fn request_client_save(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        id: DocId,
        after: impl FnOnce(&mut Self, &egui::Context) + 'static,
        failed: impl FnOnce(&mut Self, &egui::Context) + 'static,
    ) -> bool {
        let Some(name) = self.session.get(id).map(|document| document.name.clone()) else {
            failed(self, ctx);
            return false;
        };
        if !self.views.get(index).and_then(|view| view.client_room()).is_some_and(|room| room.may_write()) {
            self.notify_tr("View only");
            failed(self, ctx);
            return false;
        }
        let queued = self.views.get_mut(index).and_then(|view| view.client.as_mut()).is_some_and(|room| room.request_commit().is_ok());
        if !queued {
            self.notify_tr("The room's Save could not start.");
            failed(self, ctx);
            return false;
        }
        self.page_saves.push(PageSave { view: index, id, name, after: Box::new(after), failed: Box::new(failed) });
        ctx.request_repaint();
        // The click did not write anything yet: the answer finishes the save on a later frame.
        false
    }

    /// A page room's or page client's Save answer, read on a later frame (increments 1.29/1.32):
    /// the room committed and published the base, answered `Idle`, or refused. Runs the pending
    /// save's continuation, exactly as the desktop's hosted save does.
    #[cfg(feature = "collab")]
    pub(crate) fn finish_page_save(&mut self, ctx: &egui::Context, index: usize, answer: pdfcraft_collab_adapter::SaveAnswer, base: Option<Vec<u8>>) {
        let Some(position) = self.page_saves.iter().position(|save| save.view == index) else { return };
        let save = self.page_saves.remove(position);
        // The transport took the base and has not answered yet (a page's `fetch`): the save keeps
        // its place for the receipt.
        if matches!(answer, pdfcraft_collab_adapter::SaveAnswer::Pending) {
            self.page_saves.insert(position, save);
            return;
        }
        // A tab discarded while its Save waited (Don't save) has no document to mark.
        if self.session.get(save.id).is_none() {
            return;
        }
        let published = self
            .views
            .get(index)
            .is_some_and(|view| view.page_room().is_some_and(|room| room.published()) || view.client_room().is_some_and(|room| room.published()));
        let id = save.id;
        let finish = |app: &mut Self, bytes: Vec<u8>| app.finish_save(ctx, id, Arc::new(bytes), None);
        match answer {
            pdfcraft_collab_adapter::SaveAnswer::Committed(committed) => {
                let Some(bytes) = base else {
                    self.notify_error("the room committed but its base could not be read");
                    (save.failed)(self, ctx);
                    return;
                };
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = None;
                    view.save_ticks = 0;
                }
                if !finish(self, bytes) {
                    (save.failed)(self, ctx);
                    return;
                }
                self.notify(format!("Committed {} as version {}", save.name, committed.version));
                (save.after)(self, ctx);
            }
            pdfcraft_collab_adapter::SaveAnswer::Refused(error) => {
                let conflict = matches!(&error, pdfcraft_collab_adapter::AdapterError::Conflict(_)).then(|| error.to_string());
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = conflict;
                }
                self.notify_fmt("Couldn't publish {name}: {e}", &[("name", &save.name), ("e", &error.to_string())]);
                (save.failed)(self, ctx);
            }
            pdfcraft_collab_adapter::SaveAnswer::Idle => {
                let Some(bytes) = base else {
                    self.notify_tr("There is nothing new to publish: make a change before saving this room.");
                    (save.failed)(self, ctx);
                    return;
                };
                if !published {
                    self.notify_tr("There is nothing new to publish: make a change before saving this room.");
                    (save.failed)(self, ctx);
                    return;
                }
                if !finish(self, bytes) {
                    (save.failed)(self, ctx);
                    return;
                }
                (save.after)(self, ctx);
            }
            // Returned before the match: a transport that still holds the base keeps the save.
            pdfcraft_collab_adapter::SaveAnswer::Pending => {}
        }
    }

    /// Drain a hosted session's publication queue on a cadence: a cabinet that was down when Save
    /// ran is asked again, and the answer is shown. An answer the asynchronous transport produced
    /// (the page's `fetch`, increment 1.34) finishes the Save that waited for it. The local dirty
    /// mark is left alone — the document may have moved past the queued base, and the next Save
    /// publishes the newest one.
    pub(crate) fn retry_session_save(&mut self, ctx: &egui::Context, index: usize) {
        /// Room ticks (250 ms each) between probes: a cabinet that is down is not asked once per
        /// presence read.
        const RETRY_TICKS: u8 = 8;
        let answer = {
            let Some(view) = self.views.get_mut(index) else { return };
            let Some(save) = view.session_save.as_mut() else { return };
            if !save.pending() {
                view.save_ticks = 0;
                return;
            }
            view.save_ticks = view.save_ticks.wrapping_add(1);
            if view.save_ticks % RETRY_TICKS != 0 {
                return;
            }
            save.retry()
        };
        // A Save that handed its base to the transport finishes when this answer arrives; without
        // one waiting the answer is only news.
        if self.finish_session_pending(ctx, index, answer.clone()) {
            return;
        }
        match answer {
            SaveAnswer::Committed(committed) => {
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = None;
                    view.save_ticks = 0;
                }
                self.notify(format!("Published the room as version {}", committed.version));
            }
            SaveAnswer::Refused(error) => {
                // A 409 empties the queue, so the next tick stops probing; the room stays dirty
                // until the operator resolves the cabinet's copy.
                let conflict = matches!(&error, pdfcraft_collab_adapter::AdapterError::Conflict(_)).then(|| error.to_string());
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = conflict;
                }
                self.notify_error(error);
            }
            // Nothing new to publish, or the transport still has the base: neither is news.
            SaveAnswer::Pending | SaveAnswer::Idle => {}
        }
    }

    /// Finish the session Save that waited for `answer`, when one did (increment 1.34). Returns
    /// whether a save was completed or refused; `Pending`/`Idle` leave it waiting and return
    /// `true` so the caller does not report the same answer twice.
    fn finish_session_pending(&mut self, ctx: &egui::Context, index: usize, answer: SaveAnswer) -> bool {
        let Some(position) = self.session_saves.iter().position(|save| save.view == index) else { return false };
        if matches!(answer, SaveAnswer::Pending | SaveAnswer::Idle) {
            return true;
        }
        let save = self.session_saves.remove(position);
        if self.session.get(save.id).is_none() {
            return true;
        }
        let SessionSavePending { id, name, bytes, after, failed, .. } = save;
        match answer {
            SaveAnswer::Committed(committed) => {
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = None;
                    view.save_ticks = 0;
                }
                if !self.finish_save(ctx, id, bytes, None) {
                    failed(self, ctx);
                    return true;
                }
                self.notify(format!("Committed {name} as version {}", committed.version));
                after(self, ctx);
            }
            SaveAnswer::Refused(error) => {
                let conflict = matches!(&error, pdfcraft_collab_adapter::AdapterError::Conflict(_)).then(|| error.to_string());
                if let Some(view) = self.views.get_mut(index) {
                    view.save_conflict = conflict;
                }
                self.notify_fmt("Couldn't publish {name}: {e}", &[("name", &name), ("e", &error.to_string())]);
                failed(self, ctx);
            }
            SaveAnswer::Pending | SaveAnswer::Idle => {}
        }
        true
    }

    /// The browser's save picker answered: where the bytes went, a failure or a cancel.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn save_flow_pass(&mut self, ctx: &egui::Context) {
        let Some(ticket) = self.pending_save.as_ref().and_then(|p| p.browser.as_ref()).map(|b| b.ticket) else { return };
        let Some(picked) = self.host.files().take_answer(ticket) else { return };
        let Some(mut pending) = self.pending_save.take() else { return };
        let Some(browser) = pending.browser.take() else { return };
        let id = pending.key;
        let name = self.session.get(id).map(|d| d.name.clone()).unwrap_or_default();
        let saved = match picked {
            // The picker wrote the file the user chose; the document takes its name.
            Picked::Saved { path, .. } => {
                let saved = self.finish_delivery(ctx, browser.snapshot, Some(path.to_string_lossy().into_owned()));
                if saved {
                    self.notify_fmt("Saved {name}", &[("name", &short_name(&path))]);
                }
                saved
            }
            // A download names no file the app could write again: the document keeps its own.
            Picked::Downloaded(file) => {
                let saved = self.finish_delivery(ctx, browser.snapshot, None);
                if saved {
                    self.notify_fmt("Downloaded {name}", &[("name", &file)]);
                }
                saved
            }
            Picked::Failed(e) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", &name), ("e", &e)]);
                false
            }
            // Open answers never come to a save.
            Picked::Cancelled | Picked::Unavailable(_) | Picked::Paths(_) | Picked::Contents(_) => false,
        };
        let then = if saved { pending.after.take() } else { pending.failed.take() };
        if let Some(then) = then {
            then(self, ctx);
        }
    }

    /// Each pass: the save picker's answer, and the changed-on-disk question's. Neither is the
    /// frame's input: both are taken once from where they wait, so a second pass in a frame finds
    /// nothing the first took, and no answer is applied twice.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn save_flow_pass(&mut self, ctx: &egui::Context) {
        if let Some(step) = self.save_flow.take_pick(self.host.files(), &self.watch) {
            self.run_save_step(ctx, step);
        }
        let Some(prompt) = self.pending_save.as_ref().and_then(|p| p.prompt) else { return };
        let Some(result) = self.dialogs.take_by_id::<StandardPrompt>(prompt) else { return };
        if let Some(pending) = self.pending_save.as_mut() {
            pending.prompt = None;
        }
        let step = match result.ok().map(|answer| answer.choice) {
            // Replace: write over the version on disk.
            Some(PromptChoice::Proceed) => self.save_flow.replace(),
            // Save As…: leave that version alone and ask where to put this one.
            Some(PromptChoice::Alternate) => self.save_flow.save_elsewhere(self.host.files()),
            _ => match self.save_flow.cancel(self.host.files()) {
                Some(step) => step,
                None => return,
            },
        };
        self.run_save_step(ctx, step);
    }

    /// Carry out what the save flow asked for next. Returns `true` if the document was written.
    #[cfg(not(target_arch = "wasm32"))]
    fn run_save_step(&mut self, ctx: &egui::Context, step: SaveStep<DocId>) -> bool {
        match step {
            SaveStep::Write { key, path, target, .. } => self.write_step(ctx, key, &path, target),
            SaveStep::AskChangedOnDisk { key, .. } => {
                // The file on disk is another version than the document came from (#2166).
                let name = self.session.get(key).map(|d| d.name.clone()).unwrap_or_default();
                // Production's wording and buttons: Save anyway is an ordinary answer, not a red Replace.
                let message = crate::i18n::fmt(
                    tl!("“{name}” changed on disk after it was opened or last saved. Saving now replaces that newer version with this one."),
                    &[("name", &name)],
                );
                let prompt = StandardPrompt::custom(message)
                    .title(tl!("Save over the changed file?").to_string())
                    .button(PromptChoice::Proceed, tl!("Save anyway").to_string())
                    .button(PromptChoice::Alternate, tl!("Save as…").to_string())
                    .button(PromptChoice::Cancel, tl!("Cancel").to_string())
                    // Production's order: Save as… between Cancel and Save anyway.
                    .alternate_role(craft::ui::sections::DialogRole::Alternative);
                let prompt = crate::dialogs::host::open(self, prompt);
                if let Some(pending) = self.pending_save.as_mut().filter(|p| p.key == key) {
                    pending.prompt = Some(prompt);
                }
                false
            }
            SaveStep::Cancelled { key } => {
                if let Some(failed) = self.pending_save.take_if(|p| p.key == key).and_then(|p| p.failed) {
                    failed(self, ctx);
                }
                false
            }
            SaveStep::Picking | SaveStep::Busy => false,
        }
    }

    /// The flow's Write step: write document `id` to `path`, then run what waited on the save.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_step(&mut self, ctx: &egui::Context, id: DocId, path: &Path, target: SaveTarget) -> bool {
        // An Apply redactions or an Undo of one while the picker was open makes the name it
        // proposed wrong: ask again with the name for the current content.
        let asked = self.pending_save.as_ref().filter(|p| p.key == id).map(|p| p.redactions);
        if let Some(asked) = asked
            && let Some(index) = self
                .views
                .iter()
                .position(|v| v.id == id && (v.redactions_applied > 0, restores_saved_redactions(v, self.session.get(v.id))) != asked)
        {
            let (after, failed) = self.pending_save.take().map(|p| (p.after, p.failed)).unwrap_or_default();
            let _ = self.save_flow.cancel(self.host.files());
            return self.save_then(
                ctx,
                index,
                SaveTarget::As,
                move |app, ctx| {
                    if let Some(after) = after {
                        after(app, ctx);
                    }
                },
                move |app, ctx| {
                    if let Some(failed) = failed {
                        failed(app, ctx);
                    }
                },
            );
        }
        let saved = self.save_doc_to(ctx, id, path, target);
        if !saved {
            self.save_flow.failed(&id);
        }
        let pending = self.pending_save.take_if(|p| p.key == id);
        if saved {
            if let Some(after) = pending.and_then(|p| p.after) {
                after(self, ctx);
            }
        } else if let Some(failed) = pending.and_then(|p| p.failed) {
            failed(self, ctx);
        }
        saved
    }

    /// The Lock signatures dialog answered (#2149): lock the document's Fill & Sign marks into
    /// its pages first when `lock`, then save as was asked. With `remember`, the answer becomes
    /// the preference (flatten on every save, or never ask again). Nothing changes when locking
    /// fails: the document still counts as holding a placed signature, so the next save asks
    /// again, and the answer isn't remembered. The placed-signature mark stays until the save
    /// succeeds, so a save that fails or is cancelled asks again too.
    pub(crate) fn answer_lock_signatures(&mut self, ctx: &egui::Context, lock: bool, remember: bool) {
        let Some(p) = self.pending_lock.take() else { return };
        if lock && !self.flatten_fill_sign_on_save && !self.flatten_fill_sign_in(ctx, p.id) {
            (p.failed)(self, ctx);
            return;
        }
        self.lock_answered = Some(p.id);
        if remember {
            if lock {
                self.flatten_fill_sign_on_save = true;
            } else {
                self.ask_to_lock_signatures = false;
            }
        }
        if let Some(index) = self.views.iter().position(|v| v.id == p.id) {
            self.save_then(ctx, index, p.target, p.after, p.failed);
        } else {
            (p.failed)(self, ctx);
        }
    }

    /// Lock now, on the notice shown after a signature is placed (#2149): lock document `id`'s
    /// Fill & Sign marks into its pages, as the save-time question's Lock does but without
    /// saving. Undoable. The next save doesn't ask, as no Fill & Sign mark is left to lock; the
    /// placed-signature mark itself stays, so undoing the lock brings back both the notice and the
    /// save-time question. Never on a digitally signed document.
    pub(crate) fn lock_signatures_now(&mut self, ctx: &egui::Context, id: DocId) {
        if self.session.get(id).is_none_or(|d| d.is_signed()) {
            return;
        }
        if self.flatten_fill_sign_in(ctx, id) {
            self.notify_tr("Signature locked into the page.");
        }
    }

    /// Lock document `id`'s Fill & Sign marks into its pages (an undoable edit). Returns false,
    /// having told the user why, when that fails.
    fn flatten_fill_sign_in(&mut self, ctx: &egui::Context, id: DocId) -> bool {
        let before = self.session.get(id).map(|d| d.edit_generation());
        if let Err(e) = self.session.apply(id, pdfcraft_engine::Edit::FlattenFillSign) {
            self.notify_error(e);
            return false;
        }
        if before != self.session.get(id).map(|d| d.edit_generation())
            && let Some(doc) = self.session.get(id)
            && let Some(view) = self.views.iter_mut().find(|v| v.id == id)
        {
            view.document_changed(ctx, &doc.info);
            // The marks left the comments: a selected one is gone, and its (page, index) could
            // now name another comment.
            view.session.comments.clear_selection();
        }
        true
    }

    /// Write document `id` to `dest` through the host's file service and, unless the target is
    /// the document's own file kept as it is, make `dest` the document's file. Returns `true` if
    /// written. The service writes atomically on the desktop and hands the bytes to the page or
    /// the browser's downloads on the web.
    fn save_doc_to(&mut self, ctx: &egui::Context, id: DocId, dest: &Path, target: SaveTarget) -> bool {
        let dest_text = dest.to_string_lossy().into_owned();
        let Some((_, bytes)) = self.document_bytes(ctx, id, target, Some(&dest_text)) else { return false };
        #[cfg(target_arch = "wasm32")]
        let Some(snapshot) = self.delivery_snapshot(id, bytes.clone()) else { return false };
        let intent = if target == SaveTarget::InPlace { WriteIntent::Save } else { WriteIntent::SaveAs };
        let to_page = match self.host.files().write(dest, &bytes, intent) {
            Ok(to_page) => to_page,
            Err(e) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", &dest_text), ("e", &e.to_string())]);
                return false;
            }
        };
        // Windows: a tab opened from an attachment keeps its parent's Mark-of-the-Web (#7888).
        #[cfg(not(target_arch = "wasm32"))]
        if !to_page {
            self.mark_written_from(id, dest);
        }
        // Our own write is not a change on disk to reload (#431), and the flow is free again.
        #[cfg(not(target_arch = "wasm32"))]
        self.save_flow.written(&mut self.watch, id, dest);
        #[cfg(not(target_arch = "wasm32"))]
        let saved = self.finish_save(ctx, id, bytes, Some(dest_text));
        #[cfg(target_arch = "wasm32")]
        let saved = self.finish_delivery(ctx, snapshot, Some(dest_text));
        if !saved {
            return false;
        }
        // A page that took the bytes reports where they went itself; the browser's downloads say
        // nothing, so the notice does.
        if !to_page {
            let short = short_name(dest);
            if cfg!(target_arch = "wasm32") {
                self.notify_fmt("Downloaded {name}", &[("name", &short)]);
            } else {
                self.notify_fmt("Saved {name}", &[("name", &short)]);
            }
        }
        #[cfg(target_os = "macos")]
        crate::macos_association::repair(dest);
        true
    }

    /// The bytes a save of document `id` writes, with the document's name; `None` (with a notice
    /// when something failed) when nothing should be written. Commits what is typed and runs the
    /// document's Will Save actions first. `dest` is the file being written, when known.
    fn document_bytes(&mut self, ctx: &egui::Context, id: DocId, target: SaveTarget, dest: Option<&str>) -> Option<(String, Arc<Vec<u8>>)> {
        // Save As answers on a later pass: commit what was typed meanwhile, too (#166), even if
        // another tab is active by then.
        if !self.commit_typing_in(ctx, id) || !self.flatten_fill_sign_for_save(ctx, id) {
            return None;
        }
        let recovered = self.recovered_paths.contains(&id);
        let Some((name, full)) = self.session.get(id).map(|d| {
            // Save As to another file and a recovered document are clean copies, without earlier
            // revisions that may retain deleted pages or replaced text (#2165, #3923). A signed
            // document stays incremental so its signatures keep covering the file.
            let full = (target != SaveTarget::InPlace || recovered)
                && !d.path.as_deref().is_some_and(|p| dest.is_some_and(|dest| crate::same_file(p, dest)))
                && d.read_only_reason.is_none()
                && !d.is_signed();
            (d.name.clone(), full)
        }) else {
            self.notify_tr("The document was closed before it could be saved.");
            return None;
        };
        self.run_document_actions(ctx, id, pdfcraft_engine::js::DocumentScriptEvent::WillSave);
        let bytes = if full { self.session.save_full_bytes(id) } else { self.session.save_bytes(id) };
        match bytes.and_then(|b| self.session.check_save(id, &b).map(|()| b)) {
            Ok(b) => Some((name, b)),
            Err(e) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", &name), ("e", &e.to_string())]);
                None
            }
        }
    }

    #[cfg(any(target_arch = "wasm32", test))]
    fn delivery_snapshot(&self, id: DocId, bytes: Arc<Vec<u8>>) -> Option<DeliverySnapshot> {
        let doc = self.session.get(id)?;
        Some(DeliverySnapshot {
            id,
            generation: doc.content_generation(),
            reload_generation: doc.reload_generation(),
            base: doc.saved_bytes(),
            bytes,
            redactions: self.views.iter().find(|view| view.id == id).map_or(0, |view| view.redactions_applied),
            redaction_lineage: doc.redaction_lineage(),
        })
    }

    /// Do not rebase a newer edit or reloaded document on an older delivered snapshot.
    #[cfg(any(target_arch = "wasm32", test))]
    fn finish_delivery(&mut self, ctx: &egui::Context, snapshot: DeliverySnapshot, path: Option<String>) -> bool {
        let Some(doc) = self.session.get(snapshot.id) else { return false };
        // A form or text draft can change after the byte snapshot without bumping the engine
        // generation yet. It must not be hidden by a successful completion or close callback.
        let pending_typing = self.views.iter().enumerate().any(|(i, view)| view.id == snapshot.id && self.has_unsaved_typing(i));
        if pending_typing
            || doc.content_generation() != snapshot.generation
            || doc.reload_generation() != snapshot.reload_generation
            || !Arc::ptr_eq(&doc.saved_bytes(), &snapshot.base)
        {
            if doc.reload_generation() == snapshot.reload_generation && Arc::ptr_eq(&doc.saved_bytes(), &snapshot.base) {
                for view in self.views.iter_mut().filter(|view| view.id == snapshot.id) {
                    // The older download is real even though newer edits must stay dirty. Record
                    // what it delivered so a later Undo cannot silently restore redacted content.
                    view.redactions_downloaded = snapshot.redactions;
                    view.redactions_delivered_lineage = snapshot.redaction_lineage.clone();
                }
            }
            self.notify_tr("An earlier version was saved.");
            return false;
        }
        if !self.finish_save(ctx, snapshot.id, snapshot.bytes, path) {
            return false;
        }
        for view in self.views.iter_mut().filter(|view| view.id == snapshot.id) {
            view.redactions_applied = snapshot.redactions;
            view.redactions_downloaded = snapshot.redactions;
            view.redactions_delivered_lineage = snapshot.redaction_lineage.clone();
        }
        true
    }

    /// The redactions of document `id` are in the file just written: the next Save writes in place.
    pub(crate) fn clear_redaction_counts(&mut self, id: DocId) {
        for view in self.views.iter_mut().filter(|v| v.id == id) {
            view.redactions_applied = 0;
            view.redactions_undone_after_save = 0;
            view.saved_redactions_cut_off = false;
        }
    }

    /// The document `id` was written as `bytes`: it is saved now, under `path` when it takes a new
    /// file. Returns `true` unless reopening the written bytes failed.
    fn finish_save(&mut self, ctx: &egui::Context, id: DocId, bytes: Arc<Vec<u8>>, path: Option<String>) -> bool {
        match self.session.mark_saved(id, bytes, path) {
            Ok(()) => {
                self.forget_recovery(id);
                self.placed_signatures.remove(&id);
                // The tab in use: `sync_views` brings any other tab of the document up to date.
                if let Some(doc) = self.session.get(id)
                    && let Some(view) = self.asking_tab(id).and_then(|i| self.views.get_mut(i))
                {
                    view.document_changed(ctx, &doc.info);
                }
                // Saving over a version that changed on disk keeps this one: nothing to ask.
                for view in self.views.iter_mut().filter(|v| v.id == id) {
                    view.disk_changed = false;
                }
                self.clear_redaction_counts(id);
                true
            }
            Err(e) => {
                self.notify_fmt("Saved, but reopening failed: {e}", &[("e", &e.to_string())]);
                false
            }
        }
    }
}

/// Whether `view` holds content that a saved or delivered Apply redactions removed: a saved step
/// is undone, cannot be redone, fewer steps are in effect than were delivered, or the document's
/// redaction lineage does not start with the delivered one (or the document is missing).
fn restores_saved_redactions(view: &crate::DocView, doc: Option<&pdfcraft_engine::Document>) -> bool {
    view.redactions_undone_after_save > 0
        || view.saved_redactions_cut_off
        || view.redactions_applied < view.redactions_downloaded
        || doc.is_none_or(|d| !d.redaction_lineage().starts_with(&view.redactions_delivered_lineage))
}

/// `name` without the `_Redacted` that [`pdfcraft_engine::redacted_file_name`] adds before the
/// extension ("contract_Redacted.pdf" gives "contract.pdf"). Any other name is returned as it is.
pub(crate) fn unredacted_file_name(name: &str) -> String {
    let cut = name.len().saturating_sub(4);
    let (stem, ext) = match (name.get(..cut), name.get(cut..)) {
        (Some(stem), Some(ext)) if ext.eq_ignore_ascii_case(".pdf") => (stem, ext),
        _ => (name, ""),
    };
    match stem.strip_suffix("_Redacted") {
        Some(base) if !base.is_empty() => format!("{base}{ext}"),
        _ => name.to_string(),
    }
}

/// The file name of `path`, for the notice after a save.
fn short_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    fn app() -> PdfCraftApp {
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&egui::Context::default(), "source.pdf", None, include_bytes!("../../tests/data/form.pdf").to_vec()).unwrap();
        app
    }

    fn apply_redaction(app: &mut PdfCraftApp, ctx: &egui::Context) {
        use pdfcraft_engine::{NewAnnotation, Shape, Style, rect_quad};
        let previous = app.views[0].redactions_applied;
        let shape = Shape::Redact { quads: vec![rect_quad([10.0, 140.0, 90.0, 180.0])], overlay: String::new(), look: Default::default() };
        let mark = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() };
        assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::AddAnnotation(mark)));
        assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::ApplyRedactions { pages: None }));
        assert_eq!(app.views[0].redactions_applied, previous + 1);
    }

    #[test]
    fn batch_redaction_delivery_tracks_undo_redo_and_rebranch() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style, rect_quad};
        let shape = Shape::Redact { quads: vec![rect_quad([10.0, 140.0, 90.0, 180.0])], overlay: String::new(), look: Default::default() };
        let mark = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() };
        assert!(app.apply_edit(&ctx, Edit::AddAnnotation(mark)));
        let batch = || Edit::Batch { label: "Batch redaction".into(), edits: vec![Edit::ApplyRedactions { pages: None }] };
        assert!(app.apply_edit(&ctx, batch()));
        assert_eq!(app.views[0].redactions_applied, 1);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        assert!(app.finish_delivery(&ctx, snapshot, None));
        app.undo(&ctx);
        assert_eq!(app.views[0].redactions_applied, 0);
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)));
        // Even stale UI counters cannot bypass the engine lineage guard.
        app.views[0].redactions_applied = 1;
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)));
        app.views[0].redactions_applied = 0;
        app.redo(&ctx);
        assert_eq!(app.views[0].redactions_applied, 1);
        assert!(!super::restores_saved_redactions(&app.views[0], app.session.get(id)));
        app.undo(&ctx);
        assert!(app.apply_edit(&ctx, batch()));
        assert_eq!(app.views[0].redactions_applied, 1);
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)));
    }

    #[test]
    fn host_delivery_records_redactions_but_copy_does_not() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        app.host_save = Some(Box::new(|_, _, _| Ok(())));
        apply_redaction(&mut app, &ctx);
        assert_eq!(app.save_to_host(&ctx, id, "copy.pdf", SaveTarget::Copy), Some(true));
        assert_eq!(app.views[0].redactions_downloaded, 0);
        assert_eq!(app.save_to_host(&ctx, id, "source.pdf", SaveTarget::InPlace), Some(true));
        assert_eq!(app.views[0].redactions_downloaded, 1);
        assert_eq!(app.views[0].redactions_delivered_lineage, app.session.get(id).unwrap().redaction_lineage());
        app.undo(&ctx);
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)));
    }

    #[test]
    fn delivered_snapshot_keeps_redaction_count() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let bytes = app.session.save_bytes(id).unwrap();
        let snapshot = app.delivery_snapshot(id, bytes).unwrap();
        assert!(app.finish_delivery(&ctx, snapshot, None));
        assert_eq!((app.views[0].redactions_applied, app.views[0].redactions_downloaded), (1, 1));
    }

    #[test]
    fn delayed_delivery_does_not_discard_newer_edits() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let bytes = app.session.save_bytes(id).unwrap();
        let snapshot = app.delivery_snapshot(id, bytes).unwrap();
        assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        let generation = app.session.get(id).unwrap().edit_generation();
        let undo = app.session.get(id).unwrap().can_undo().map(str::to_owned);
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        let doc = app.session.get(id).unwrap();
        assert_eq!(doc.edit_generation(), generation);
        assert!(doc.dirty);
        assert_eq!(doc.can_undo(), undo.as_deref());
        assert_eq!(app.views[0].redactions_downloaded, 1, "the older download did deliver this redaction");
        assert!(!app.views[0].saved_redactions_cut_off, "an unrelated edit did not undo the delivered redaction");
        app.undo(&ctx); // the rotation
        app.undo(&ctx); // the delivered redaction
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)), "undoing the delivered redaction must be noticed");
    }

    #[test]
    fn delayed_delivery_cannot_discard_a_queued_view_edit() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        let generation = app.session.get(id).unwrap().edit_generation();
        app.views[0].session.pending_edit = Some(pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert_eq!(app.session.get(id).unwrap().edit_generation(), generation);
        assert!(app.views[0].session.pending_edit.is_some());
        assert_eq!(app.views[0].redactions_downloaded, 1);
    }

    #[test]
    fn delayed_delivery_before_another_redaction_keeps_both_histories_distinct() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        apply_redaction(&mut app, &ctx);
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert_eq!((app.views[0].redactions_applied, app.views[0].redactions_downloaded), (2, 1));
        assert!(!app.views[0].saved_redactions_cut_off, "adding a redaction did not undo the delivered one");
        assert!(app.session.get(id).unwrap().dirty);
    }

    #[test]
    fn delayed_delivery_after_undo_preserves_redaction_cutoff() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        app.undo(&ctx);
        assert_eq!(app.views[0].redactions_applied, 0);
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)));
        assert_eq!(app.views[0].redactions_downloaded, 1);
    }

    #[test]
    fn redo_after_delayed_delivery_restores_the_delivered_redaction() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        let delivered = snapshot.redaction_lineage.clone();
        app.undo(&ctx);
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)));
        app.redo(&ctx);
        assert_eq!(app.session.get(id).unwrap().redaction_lineage(), delivered);
        assert!(!super::restores_saved_redactions(&app.views[0], app.session.get(id)));
    }

    #[test]
    fn undo_then_redo_of_delivered_redaction_keeps_its_identity() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        let lineage = snapshot.redaction_lineage.clone();
        app.undo(&ctx);
        app.redo(&ctx);
        assert_eq!(app.views[0].redactions_applied, 1);
        assert_eq!(app.session.get(id).unwrap().redaction_lineage(), lineage, "redo restored the original identity");
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert!(!super::restores_saved_redactions(&app.views[0], app.session.get(id)), "redo restored the exact delivered step");
    }

    #[test]
    fn undo_then_different_redaction_does_not_replace_the_delivered_one() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        let lineage = snapshot.redaction_lineage.clone();
        app.undo(&ctx);
        apply_redaction(&mut app, &ctx);
        assert_eq!(app.views[0].redactions_applied, 1);
        assert_ne!(app.session.get(id).unwrap().redaction_lineage(), lineage, "the replacement has a new identity");
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert!(super::restores_saved_redactions(&app.views[0], app.session.get(id)), "a different step did not restore the delivered redaction");
    }

    #[test]
    fn delayed_delivery_keeps_a_queued_edit_in_the_other_split_pane() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        app.split_tab(&ctx, 0, false);
        assert_eq!(app.views.len(), 2);
        assert_eq!(app.views[1].id, id);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        app.views[1].session.pending_edit = Some(pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert!(app.views[1].session.pending_edit.is_some());
        assert!(app.views.iter().all(|view| view.redactions_downloaded == 1));
    }

    #[test]
    fn revert_after_a_current_redacted_delivery_keeps_that_saved_lineage() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        assert!(app.finish_delivery(&ctx, snapshot, None));
        assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        app.revert_active(&ctx);
        assert!(!super::restores_saved_redactions(&app.views[0], app.session.get(id)), "the saved base still has the delivered redaction");
        assert_eq!(app.views[0].redactions_downloaded, 1);
    }

    #[test]
    fn revert_after_a_stale_redacted_delivery_restores_the_older_saved_base() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert!(!super::restores_saved_redactions(&app.views[0], app.session.get(id)));
        app.revert_active(&ctx);
        assert!(
            super::restores_saved_redactions(&app.views[0], app.session.get(id)),
            "the older saved base does not contain the delivered redaction"
        );
    }

    #[test]
    fn delivery_from_before_reload_cannot_modify_the_replacement() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let base = app.session.get(id).unwrap().saved_bytes();
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        app.session.reload(id, base).unwrap();
        app.views[0].saved_redactions_cut_off = false;
        let generation = app.session.get(id).unwrap().edit_generation();
        assert!(!app.finish_delivery(&ctx, snapshot, None));
        assert_eq!(app.session.get(id).unwrap().edit_generation(), generation);
        assert!(!app.views[0].saved_redactions_cut_off);
        assert_eq!(app.views[0].redactions_downloaded, 0, "the older delivery must not record its redactions in the replacement");
        assert!(app.views[0].redactions_delivered_lineage.is_empty(), "the older delivery must not record its lineage in the replacement");
    }

    #[test]
    fn a_display_change_during_delivery_does_not_make_it_stale() {
        let mut app = app();
        let ctx = egui::Context::default();
        let id = app.views[0].id;
        apply_redaction(&mut app, &ctx);
        let snapshot = app.delivery_snapshot(id, app.session.save_bytes(id).unwrap()).unwrap();
        assert!(app.session.set_hide_comments(id, true));
        assert!(app.finish_delivery(&ctx, snapshot, None));
        assert!(!app.session.get(id).unwrap().dirty);
    }
}
