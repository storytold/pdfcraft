use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use craft::dialogs::save::{SaveDocument, SaveStep};
use craft::host::{FileFilter, WriteIntent};
#[cfg(target_arch = "wasm32")]
use craft::host::{PickId, PickRequest, Picked};
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::dialog::{DialogId, PromptChoice, StandardPrompt};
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
    /// What baking Fill & Sign said for these bytes, shown once they are saved.
    baked: Option<String>,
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

/// A save held back by [`Dialog::LockSignatures`](crate::Dialog::LockSignatures) (#2149).
pub struct PendingLock {
    pub id: DocId,
    pub(crate) target: SaveTarget,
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
    #[cfg(not(target_arch = "wasm32"))]
    guard: Option<crate::agent_scope::Guard>,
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
        if crate::agent_scope::confined() && target != SaveTarget::InPlace {
            self.notify_tr(crate::confined_files::AGENT_DIALOG_REFUSAL);
            failed(self, ctx);
            return false;
        }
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
            if crate::agent_scope::confined() {
                self.notify_tr(crate::confined_files::AGENT_DIALOG_REFUSAL);
                failed(self, ctx);
                return false;
            }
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
        if crate::agent_scope::confined() {
            let refused = match path.as_deref() {
                Some(path) if target == SaveTarget::InPlace => {
                    let path = Path::new(path);
                    crate::agent_scope::check(path, crate::agent_scope::FileUse::Read)
                        .and_then(|()| crate::agent_scope::check(path, crate::agent_scope::FileUse::Write))
                        .err()
                }
                _ => Some(crate::confined_files::AGENT_DIALOG_REFUSAL.into()),
            };
            if let Some(reason) = refused {
                self.notify(reason);
                failed(self, ctx);
                return false;
            }
        }
        let pending = PendingSave {
            key: id,
            #[cfg(not(target_arch = "wasm32"))]
            guard: crate::agent_scope::current(),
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
        let Some((_, bytes, baked)) = self.document_bytes(ctx, id, target, None) else {
            if let Some(failed) = pending.failed.take() {
                failed(self, ctx);
            }
            return false;
        };
        let file_name = if name.to_ascii_lowercase().ends_with(".pdf") { name } else { format!("{name}.pdf") };
        let mut request = PickRequest::save("document").file_name(file_name).suggested_extension("pdf");
        request.filters = vec![FileFilter::new("PDF", &["pdf"])];
        let Some(snapshot) = self.delivery_snapshot(id, bytes) else {
            self.keep_bake_notice(id, baked);
            if let Some(failed) = pending.failed.take() {
                failed(self, ctx);
            }
            return false;
        };
        let ticket = self.host.files().save(request, snapshot.bytes.to_vec());
        pending.browser = Some(BrowserSave { ticket, snapshot, baked });
        self.pending_save = Some(pending);
        false
    }

    /// Deliver through a connected embedding page; `None` leaves an unhosted save to the picker.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(super) fn save_to_host(&mut self, ctx: &egui::Context, id: DocId, name: &str, target: SaveTarget) -> Option<bool> {
        self.host_save.as_ref()?;
        let Some((_, bytes, baked)) = self.document_bytes(ctx, id, target, None) else { return Some(false) };
        let snapshot = if target == SaveTarget::Copy { None } else { self.delivery_snapshot(id, bytes.clone()) };
        if target != SaveTarget::Copy && snapshot.is_none() {
            self.keep_bake_notice(id, baked);
            return Some(false);
        }
        // An attachment's tab has no file the page could write back to.
        let save_as = target != SaveTarget::InPlace || self.attachment_tabs.contains(&id);
        let Some(host_save) = self.host_save.as_ref() else {
            self.keep_bake_notice(id, baked);
            return None;
        };
        let result = host_save(name, &bytes, save_as);
        let saved = match (result, snapshot) {
            (Ok(()), None) => true,
            (Ok(()), Some(snapshot)) => self.finish_delivery(ctx, snapshot, None),
            (Err(e), _) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", name), ("e", &e)]);
                false
            }
        };
        // What baking said follows the save, or waits for the next save.
        match baked {
            Some(said) if saved => self.notify(said),
            said => self.keep_bake_notice(id, said),
        }
        Some(saved)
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
        // What baking said follows the save's notice, or waits for the next save.
        match browser.baked {
            Some(said) if saved => self.notify(said),
            said => self.keep_bake_notice(id, said),
        }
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
        let guard = self.pending_save.as_ref().and_then(|pending| pending.guard.clone());
        crate::agent_scope::confine(guard.as_ref(), || self.save_flow_pass_inner(ctx));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_flow_pass_inner(&mut self, ctx: &egui::Context) {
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
        let guard = self.pending_save.as_ref().and_then(|pending| pending.guard.clone());
        crate::agent_scope::confine(guard.as_ref(), || self.run_save_step_inner(ctx, step))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn run_save_step_inner(&mut self, ctx: &egui::Context, step: SaveStep<DocId>) -> bool {
        match step {
            SaveStep::Write { key, path, target, .. } => self.write_step(ctx, key, &path, target),
            SaveStep::AskChangedOnDisk { key, .. } => {
                if crate::agent_scope::confined() {
                    let _ = self.save_flow.cancel(self.host.files());
                    self.run_save_step(ctx, SaveStep::Cancelled { key });
                    self.notify_tr(crate::confined_files::AGENT_DIALOG_REFUSAL);
                    return false;
                }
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
        if lock && !self.flatten_fill_sign_on_save {
            // What the bake said is shown with the save that follows (`save_doc_to`).
            let Some(said) = self.flatten_fill_sign_in(ctx, p.id) else {
                (p.failed)(self, ctx);
                return;
            };
            self.keep_bake_notice(p.id, said);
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
        if let Some(said) = self.flatten_fill_sign_in(ctx, id) {
            self.notify_tr("Signature locked into the page.");
            if let Some(said) = said {
                self.notify(said);
            }
        }
    }

    /// Lock document `id`'s Fill & Sign marks into its pages (an undoable edit). Returns what the
    /// edit said (content-list entries it left out), or `None`, having told the user why, when
    /// it fails.
    fn flatten_fill_sign_in(&mut self, ctx: &egui::Context, id: DocId) -> Option<Option<String>> {
        let before = self.session.get(id).map(|d| d.edit_generation());
        if let Err(e) = self.session.apply(id, pdfcraft_engine::Edit::FlattenFillSign) {
            self.notify_error(e);
            return None;
        }
        let mut said = None;
        if before != self.session.get(id).map(|d| d.edit_generation())
            && let Some(doc) = self.session.get(id)
        {
            said = super::edit_notices_message(&doc.edit_notices);
            if let Some(view) = self.views.iter_mut().find(|v| v.id == id) {
                view.document_changed(ctx, &doc.info);
                // The marks left the comments: a selected one is gone, and its (page, index)
                // could now name another comment.
                view.session.comments.clear_selection();
            }
        }
        Some(said)
    }

    /// Keep `said` (what baking Fill & Sign into document `id` said) for its next save, as true
    /// for the document's edit generation now. `None` keeps nothing.
    pub(crate) fn keep_bake_notice(&mut self, id: DocId, said: Option<String>) {
        let Some(said) = said else { return };
        if let Some(generation) = self.session.get(id).map(|d| d.edit_generation()) {
            self.bake_notice = Some((id, generation, said));
        }
    }

    /// What [`Self::keep_bake_notice`] kept for document `id`, while the document is still at the
    /// edit generation it was kept for: after an undo or another edit it is no longer said.
    /// Another document's stays kept.
    pub(crate) fn take_bake_notice(&mut self, id: DocId) -> Option<String> {
        let (doc, generation, said) = self.bake_notice.take()?;
        if doc != id {
            self.bake_notice = Some((doc, generation, said));
            return None;
        }
        (self.session.get(id).map(|d| d.edit_generation()) == Some(generation)).then_some(said)
    }

    /// Write document `id` to `dest` through the host's file service and, unless the target is
    /// the document's own file kept as it is, make `dest` the document's file. Returns `true` if
    /// written. The service writes atomically on the desktop and hands the bytes to the page or
    /// the browser's downloads on the web.
    fn save_doc_to(&mut self, ctx: &egui::Context, id: DocId, dest: &Path, target: SaveTarget) -> bool {
        let dest_text = dest.to_string_lossy().into_owned();
        let Some((_, bytes, baked)) = self.document_bytes(ctx, id, target, Some(&dest_text)) else { return false };
        #[cfg(target_arch = "wasm32")]
        let Some(snapshot) = self.delivery_snapshot(id, bytes.clone()) else {
            self.keep_bake_notice(id, baked);
            return false;
        };
        let intent = if target == SaveTarget::InPlace { WriteIntent::Save } else { WriteIntent::SaveAs };
        let to_page = match self.host.files().write(dest, &bytes, intent) {
            Ok(to_page) => to_page,
            Err(e) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", &dest_text), ("e", &e.to_string())]);
                // The document stays baked: the next save says it.
                self.keep_bake_notice(id, baked);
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
            self.keep_bake_notice(id, baked);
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
        // What baking Fill & Sign said (now, or kept from the Lock answer or a failed save)
        // follows the save's own notice.
        if let Some(said) = baked {
            self.notify(said);
        }
        #[cfg(target_os = "macos")]
        crate::macos_association::repair(dest);
        true
    }

    /// The bytes a save of document `id` writes, with the document's name and what baking Fill &
    /// Sign said for it (now, or kept from the Lock answer or a failed save); `None` (with a notice
    /// when something failed) when nothing should be written, the bake's notice then kept for the
    /// next save. Commits what is typed and runs the document's Will Save actions first. `dest` is
    /// the file being written, when known.
    fn document_bytes(
        &mut self,
        ctx: &egui::Context,
        id: DocId,
        target: SaveTarget,
        dest: Option<&str>,
    ) -> Option<(String, Arc<Vec<u8>>, Option<String>)> {
        // Save As answers on a later pass: commit what was typed meanwhile, too (#166), even if
        // another tab is active by then.
        if !self.commit_typing_in(ctx, id) {
            return None;
        }
        // Taken before the bake, which changes the document it is true for.
        let carried = self.take_bake_notice(id);
        let Some(baked) = self.flatten_fill_sign_for_save(ctx, id) else {
            self.keep_bake_notice(id, carried);
            return None;
        };
        let baked = join_notices(carried, baked);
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
            Ok(b) => Some((name, b, baked)),
            Err(e) => {
                self.notify_fmt("Couldn't save {name}: {e}", &[("name", &name), ("e", &e.to_string())]);
                self.keep_bake_notice(id, baked);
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
        let old_path = self.session.get(id).and_then(|d| d.path.clone());
        match self.session.mark_saved(id, bytes, path.clone()) {
            Ok(()) => {
                if let Some(new) = path {
                    self.move_export_folder(old_path.as_deref().map(Path::new), PathBuf::from(new));
                }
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
                    view.imported_image_baseline = None;
                    view.imported_image_dirty.set(None);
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

/// Two things baking said, one per line.
pub(crate) fn join_notices(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (a, b) => a.or(b),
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
mod bake_notice_tests {
    use std::sync::Arc;

    use craft::host::{AppInfo, Host, ManualJobs, Picked, ScriptedFiles};
    use craft::ui::notices::PostedNotice;
    use pdfcraft_engine::{Edit, FillMark, NewAnnotation, Shape, Style};

    use super::SaveTarget;
    use crate::PdfCraftApp;

    /// One page whose content list names object 90, which the file (read from its object
    /// headers, as it has no cross-reference table) doesn't contain: baking Fill & Sign rewrites
    /// the list and leaves that entry out.
    const DAMAGED: &[u8] = b"%PDF-1.7
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents [4 0 R 90 0 R] >>
endobj
4 0 obj
<< /Length 25 >> stream
0 0 1 rg 10 10 50 50 re f
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF
";
    const LEFT_OUT: &str = "1 entry in the content list of page 1 was left out. It named an object missing from the file, one that is not a stream, or one that could not be read.";

    /// The damaged file opened from `path`, with a Fill & Sign check mark on it, in an app whose
    /// files are `files`.
    fn marked(files: ScriptedFiles, path: &str) -> (PdfCraftApp, pdfcraft_engine::DocId) {
        let info = AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };
        let host = Host::builder(info).jobs(Arc::new(ManualJobs::new())).files(Arc::new(files)).build();
        let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
        app.open_bytes(&egui::Context::default(), "damaged.pdf", Some(path.into()), DAMAGED.to_vec()).unwrap();
        let id = app.views[0].id;
        let shape = Shape::Mark { rect: [100.0, 100.0, 116.0, 116.0], mark: FillMark::Check };
        let style = Style::default_for(&shape);
        app.session.apply(id, Edit::AddAnnotation(NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Ada".into() })).unwrap();
        (app, id)
    }

    /// Where `text` is among the notices posted so far.
    fn notice(app: &PdfCraftApp, text: &str) -> Option<usize> {
        app.posted_notices.iter().position(|n| *n == PostedNotice::new(text))
    }

    /// Lock in the save-time question bakes before the save, with automatic baking off: what
    /// the bake left out is said after the save's own notice.
    #[test]
    fn the_lock_answer_says_what_baking_left_out() {
        let ctx = egui::Context::default();
        let (mut app, id) = marked(ScriptedFiles::new(), "/bake/lock.pdf");
        app.placed_signatures.insert(id);
        assert!(!app.save_active(&ctx, SaveTarget::InPlace), "the lock question is asked");
        assert!(app.pending_lock.is_some());
        app.answer_lock_signatures(&ctx, true, false);
        let saved = notice(&app, "Saved lock.pdf").expect("saved");
        assert!(notice(&app, LEFT_OUT).is_some_and(|at| at > saved), "{:?}", app.posted_notices);
    }

    /// Saving with automatic baking on says what the bake left out after the save's own notice.
    #[test]
    fn saving_with_fill_and_sign_baked_says_what_the_content_list_left_out() {
        let ctx = egui::Context::default();
        let (mut app, _) = marked(ScriptedFiles::new(), "/bake/on.pdf");
        app.flatten_fill_sign_on_save = true;
        assert!(app.save_active(&ctx, SaveTarget::InPlace));
        let saved = notice(&app, "Saved on.pdf").expect("saved");
        assert!(notice(&app, LEFT_OUT).is_some_and(|at| at > saved), "{:?}", app.posted_notices);
    }

    /// A save that fails after baking leaves the document baked: the retry, which has nothing
    /// left to bake, still says what the bake left out.
    #[test]
    fn a_save_that_fails_after_baking_says_it_on_the_retry() {
        let ctx = egui::Context::default();
        let files = ScriptedFiles::answering([Picked::Saved { path: "/bake/retry.pdf".into(), file_type: None }]).failing_writes("/bake/denied.pdf");
        let (mut app, _) = marked(files, "/bake/denied.pdf");
        app.flatten_fill_sign_on_save = true;
        assert!(!app.save_active(&ctx, SaveTarget::InPlace), "the write fails");
        assert!(notice(&app, LEFT_OUT).is_none(), "not said with the failure: {:?}", app.posted_notices);
        app.save_active(&ctx, SaveTarget::As);
        app.save_flow_pass(&ctx);
        let saved = notice(&app, "Saved retry.pdf").expect("the retry saves");
        assert!(notice(&app, LEFT_OUT).is_some_and(|at| at > saved), "{:?}", app.posted_notices);
    }

    /// What baking said is kept only for the document state it describes: after an undo it is
    /// not said.
    #[test]
    fn a_kept_bake_notice_is_dropped_after_an_undo() {
        let (mut app, id) = marked(ScriptedFiles::new(), "/bake/undo.pdf");
        app.keep_bake_notice(id, Some("said".into()));
        app.session.undo(id).unwrap();
        assert_eq!(app.take_bake_notice(id), None);
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn file_save_questions_keep_the_request_authority() {
        use std::sync::atomic::{AtomicBool, Ordering};
        for confined in [true, false] {
            let mut app = app();
            let ctx = egui::Context::default();
            let key = app.views[0].id;
            let failed = Arc::new(AtomicBool::new(false));
            let observed = failed.clone();
            app.pending_save = Some(PendingSave {
                key,
                guard: confined.then(crate::agent_scope::deny_all),
                after: None,
                failed: Some(Box::new(move |_, _| {
                    observed.store(true, Ordering::SeqCst);
                })),
                redactions: (false, false),
                prompt: None,
            });
            assert!(!app.file_dialog_pending(), "background comparison is not a dialog");
            assert!(!app.run_save_step(&ctx, SaveStep::AskChangedOnDisk { key, path: PathBuf::from("fixture.pdf") }));
            if confined {
                assert!(app.pending_save.is_none(), "the agent's asynchronous question is refused and ended");
                assert!(failed.load(Ordering::SeqCst), "the caller receives failure");
                assert!(!app.dialogs.is_open::<StandardPrompt>());
            } else {
                assert!(app.pending_save.as_ref().is_some_and(|pending| pending.prompt.is_some()));
                assert!(app.dialogs.is_open::<StandardPrompt>(), "the person's question is unchanged");
                assert!(!failed.load(Ordering::SeqCst));
            }
        }
    }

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
