use craft::quit::{CloseAnswer, CloseGuard, CloseScope, GuardStep};
use craft::ui::dialog::{HostedUnsavedChangesDialog, UnsavedChangesDialog};
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::shell::embed::CloseDecision;
use pdfcraft_engine::DocId;

use super::PdfCraftApp;
use super::SaveTarget;

/// Closes the root window once the app allows it; the close reaches [`PdfCraftApp::close_requested`].
fn close_root_window(ctx: &egui::Context) {
    let _ = WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
    ctx.request_repaint();
}

impl PdfCraftApp {
    /// Close a tab, asking first if it has unsaved changes. A document under OCR review stays
    /// open until the review is accepted or rejected.
    pub fn request_close_tab(&mut self, ctx: &egui::Context, index: usize) {
        if self.hold_close_for_ocr_review(index) {
            return;
        }
        // Text typed into a field counts as an unsaved change. Another tab of the document (split
        // view) keeps the document's changes open, so closing this one asks only about its own.
        if self.asks_before_closing(index)
            && let Some(id) = self.views.get(index).map(|v| v.id)
        {
            if self.has_twin(index) {
                // The question is about this tab of the document (`asking_tab`).
                self.active = Some(index);
            }
            self.begin_close(ctx, CloseScope::Close, vec![id]);
        } else {
            self.close_tab(index);
        }
    }

    /// File ▸ Close all: clean documents close at once; each one with unsaved changes asks.
    /// While a document is under OCR review, nothing closes: the review comes forward first.
    pub fn close_all(&mut self, ctx: &egui::Context) {
        if self.hold_for_any_ocr_review() {
            return;
        }
        for i in (0..self.views.len()).rev() {
            if !self.has_unsaved_work(i) {
                self.close_tab(i);
            }
        }
        let dirty = self.dirty_documents();
        self.begin_close(ctx, CloseScope::Close, dirty);
    }

    /// File ▸ Revert on the active document: asks, and reverts it unless the user cancels.
    // PLAN: the `file.revert` command (commands.rs, owner pdf-hub) calls this in place of the `Dialog::Revert` confirmation.
    pub fn request_revert(&mut self, ctx: &egui::Context) {
        let Some((_, id)) = self.active_ids() else { return };
        self.begin_close(ctx, CloseScope::Revert, vec![id]);
    }

    /// A document whose OCR review is still open (a run, or a reading not yet accepted or
    /// rejected) does not close under it: closing would leave the review with nothing to apply
    /// to (#6485). The document comes to the front with its review, and a notice says what to
    /// do. Whether the close was held.
    pub(crate) fn hold_close_for_ocr_review(&mut self, index: usize) -> bool {
        let Some(id) = self.views.get(index).map(|v| v.id) else { return false };
        if !self.ocr_verify.holds_reading_of(id) {
            return false;
        }
        self.active = Some(index);
        self.ocr_verify.open = true;
        self.notify_tr("Accept or reject the OCR review before closing this document");
        true
    }

    /// Close all and Quit close every document, so a document under OCR review holds them too
    /// ([`Self::hold_close_for_ocr_review`]), even when it has no unsaved changes. Whether they
    /// were held.
    fn hold_for_any_ocr_review(&mut self) -> bool {
        self.ocr_review_index().is_some_and(|i| self.hold_close_for_ocr_review(i))
    }

    /// The tab of the document whose OCR review is still open, if any.
    fn ocr_review_index(&self) -> Option<usize> {
        self.views.iter().position(|v| self.ocr_verify.holds_reading_of(v.id))
    }

    /// The reversion itself, once the user confirmed it through the close guard's Revert question.
    pub fn revert_active(&mut self, ctx: &egui::Context) {
        let Some((_, id)) = self.active_ids() else { return };
        match self.session.revert(id) {
            Ok(()) => {
                // Revert discards uncommitted typing in every view of the reverted document.
                // Clear focus without an exit script, which could change the just-reverted document.
                for view in self.views.iter_mut().filter(|view| view.id == id) {
                    view.session.forms.focus = None;
                    view.session.forms.focused = None;
                    view.session.forms.committed = None;
                    view.session.forms.unbaked.clear();
                    view.session.pending_edit = None;
                    view.session.fill_signature = None;
                    view.session.forms.scroll_commit = None;
                    view.session.forms.refused_off_screen = None;
                }
                if let Some(i) = self.active
                    && let Some(d) = self.session.get(id)
                {
                    let view = &mut self.views[i];
                    view.document_changed(ctx, &d.info);
                    // The redactions applied since the last save are discarded too. Those in the
                    // last web download stay, so later downloads keep the `_Redacted` name.
                    let delivered_retained = d.redaction_lineage().starts_with(&view.redactions_delivered_lineage);
                    view.redactions_applied = if delivered_retained { view.redactions_downloaded } else { 0 };
                    view.redactions_undone_after_save = 0;
                    view.saved_redactions_cut_off = !delivered_retained;
                    self.share_redaction_state(i);
                }
                // A signature placed since the last save is gone with the rest: the next save
                // doesn't ask to lock it (#2149).
                self.placed_signatures.remove(&id);
                self.notify_tr("Reverted to the last saved version");
            }
            Err(e) => self.notify_error(e),
        }
    }

    /// The first tab with unsaved changes.
    pub fn first_dirty(&self) -> Option<usize> {
        (0..self.views.len()).find(|&i| self.has_unsaved_work(i))
    }

    /// The documents with unsaved changes, in tab order, each once (split view shows one twice).
    fn dirty_documents(&self) -> Vec<DocId> {
        let mut out = Vec::new();
        for (i, view) in self.views.iter().enumerate() {
            if self.has_unsaved_work(i) && !out.contains(&view.id) {
                out.push(view.id);
            }
        }
        out
    }

    /// The tab a close question about document `id` is about: the active one when it shows `id`
    /// (in split view two tabs can), else the document's first.
    pub(crate) fn asking_tab(&self, id: DocId) -> Option<usize> {
        self.active.filter(|&a| self.views.get(a).is_some_and(|v| v.id == id)).or_else(|| self.views.iter().position(|v| v.id == id))
    }

    /// Starts the unsaved-changes question for `docs` under `scope`. A newer operation replaces
    /// one still asking unless the macOS close flow owns the question or its save.
    pub(crate) fn begin_close(&mut self, ctx: &egui::Context, scope: CloseScope, docs: Vec<DocId>) {
        // The outstanding sheet's answer belongs to this guard, even if Quit arrives from the Dock.
        #[cfg(target_os = "macos")]
        if self.native_close_pending() {
            return;
        }
        let Some(first) = docs.first().copied() else { return };
        self.end_close_guard(ctx, false);
        self.close_guard = Some(CloseGuard::new(scope, docs));
        self.run_guard_step(ctx, GuardStep::Ask(first));
    }

    /// Request a normal application exit, preserving every unsaved document until answered.
    /// Returns false while the save/discard/cancel questions need a decision, or while an OCR
    /// review is still to be accepted or rejected.
    pub(crate) fn request_quit(&mut self, ctx: &egui::Context) -> bool {
        if self.hold_for_any_ocr_review() {
            ctx.request_repaint();
            return false;
        }
        let dirty = self.dirty_documents();
        if dirty.is_empty() {
            close_root_window(ctx);
            return true;
        }
        // A second quit while the quit is asking leaves the question as it is, as a second close of the window does.
        if !self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Quit) {
            self.begin_close(ctx, CloseScope::Quit, dirty);
        }
        ctx.request_repaint();
        false
    }

    /// The window's close, the one exit decision: held while an OCR review is open or a document
    /// has unsaved changes (text typed into a field counts), with the question asked; otherwise
    /// the window closes and nothing is left to recover.
    pub(crate) fn close_requested(&mut self, ctx: &egui::Context) -> CloseDecision {
        #[cfg(target_os = "macos")]
        if self.native_close_pending() {
            return CloseDecision::Hold;
        }
        if self.hold_for_any_ocr_review() {
            if self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Quit) {
                self.end_close_guard(ctx, false);
            }
            return CloseDecision::Hold;
        }
        let dirty = self.dirty_documents();
        if !dirty.is_empty() {
            // A second close of the window while the quit is asking leaves the question as it is.
            if !self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Quit) {
                self.begin_close(ctx, CloseScope::Quit, dirty);
            }
            return CloseDecision::Hold;
        }
        self.shutdown_recovery();
        CloseDecision::Close
    }

    /// Takes the answer of the unsaved-changes dialog and runs what follows. Called once per
    /// frame with the dialogs' other results.
    pub(crate) fn close_guard_pass(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "macos")]
        if self.native_save_answer(ctx) {
            return;
        }
        let Some(id) = self.close_guard_dialog else { return };
        let Some(result) = self.dialogs.take_by_id::<HostedUnsavedChangesDialog>(id) else { return };
        self.close_guard_dialog = None;
        let (answer, all) = result.ok().map_or((CloseAnswer::Cancel, false), |a| (a.answer, a.apply_to_all));
        self.answer_close(ctx, answer, all);
        ctx.request_repaint();
    }

    /// Gives the guard the user's answer for the document it asks about.
    fn answer_close(&mut self, ctx: &egui::Context, answer: CloseAnswer, all: bool) {
        let Some(scope) = self.close_guard.as_ref().map(|g| g.scope()) else { return };
        // Quitting closes the unsaved tabs one by one (and brings each forward to save it):
        // remember what was open, and which tab was active, before the first one goes (#442).
        if scope == CloseScope::Quit && answer != CloseAnswer::Cancel {
            let open = self.open_session();
            self.session_keeper.quit_started(|| open);
        }
        let Some(guard) = self.close_guard.as_mut() else { return };
        let step = if all { guard.answer_all(answer) } else { guard.answer(answer) };
        self.run_guard_step(ctx, step);
    }

    /// Runs the guard's steps until one waits for the user or a save.
    fn run_guard_step(&mut self, ctx: &egui::Context, first: GuardStep<DocId>) {
        let mut step = first;
        loop {
            match step {
                GuardStep::Ask(doc) => {
                    self.ask_close(ctx, doc);
                    return;
                }
                GuardStep::Save(doc) => {
                    self.save_for_guard(ctx, doc);
                    return;
                }
                GuardStep::Discard(doc) => {
                    if self.discard_for_guard(ctx, doc) {
                        self.end_close_guard(ctx, false);
                        return;
                    }
                    let Some(guard) = self.close_guard.as_mut() else { return };
                    step = guard.discarded();
                }
                GuardStep::Cancelled => {
                    self.end_close_guard(ctx, false);
                    return;
                }
                GuardStep::Finished => {
                    self.end_close_guard(ctx, true);
                    return;
                }
            }
        }
    }

    /// Opens the question about `doc`. A document that has no tab left, or was saved by other
    /// means meanwhile, is answered as discarded: there is nothing to ask.
    fn ask_close(&mut self, ctx: &egui::Context, doc: DocId) {
        let Some(scope) = self.close_guard.as_ref().map(|g| g.scope()) else { return };
        let asks = self.asking_tab(doc).is_some_and(|i| scope == CloseScope::Revert || self.has_unsaved_work(i));
        if !asks {
            self.answer_close(ctx, CloseAnswer::DontSave, false);
            return;
        }
        let name = self.session.get(doc).map(|d| d.name.clone()).unwrap_or_default();
        let shown = crate::dialogs::shorten_middle(&name, 80);
        // Production asks about each document in turn, with no Apply to All box (`remaining(1)` leaves it out).
        // The question as production words it, on every platform: the name in the title, the consequence as a note.
        let dialog = UnsavedChangesDialog::new(scope, shown.clone()).remaining(1);
        let dialog = if scope == CloseScope::Revert {
            dialog
        } else {
            let template = match scope {
                CloseScope::Quit => tl!("Save changes to “{name}” before quitting?"),
                _ => tl!("Save changes to “{name}” before closing?"),
            };
            let title = crate::i18n::fmt(template, &[("name", &shown)]);
            #[cfg(target_os = "macos")]
            if self.control.is_none() && self.ask_native(title.clone()) {
                return;
            }
            // craft-libs now fixes the buttons' words, order and keys on every platform, so the app
            // sets only the title and the message.
            dialog.title(title).message(tl!("Your changes will be lost if you don't save them."))
        };
        self.close_guard_dialog = Some(self.dialogs.open(HostedUnsavedChangesDialog::new(dialog)));
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn native_close_pending(&self) -> bool {
        self.save_sheet.is_some() && self.close_guard.as_ref().is_some_and(|g| g.scope() != CloseScope::Revert && g.current().is_some())
    }

    /// macOS: asks as the system's sheet on the document's window. False when there is no sheet to ask with.
    #[cfg(target_os = "macos")]
    fn ask_native(&mut self, title: String) -> bool {
        use craft::dialogs::{Message, MessageButtons, MessageLevel};
        let Some(sheet) = self.save_sheet.as_mut() else { return false };
        // A custom answer returns the label shown, even if the language changed while the sheet was open.
        let labels = (tl!("Save"), tl!("Don't save"));
        let buttons = MessageButtons::YesNoCancelCustom(labels.0.to_owned(), labels.1.to_owned(), tl!("Cancel").to_owned());
        let description = tl!("Your changes will be lost if you don't save them.").to_owned();
        sheet.ask_message(Message { level: MessageLevel::Warning, title, description, buttons }, labels);
        true
    }

    /// macOS: the sheet's answer, given to the guard. A sheet that could not be shown asks again in the app's
    /// own dialog. True when an answer came.
    #[cfg(target_os = "macos")]
    fn native_save_answer(&mut self, ctx: &egui::Context) -> bool {
        use craft::dialogs::{Answer, MessageResult};
        let Some(((save, discard), answer)) = self.save_sheet.as_mut().and_then(|s| s.take_answers().pop()) else { return false };
        let answer = match answer {
            Answer::Message(MessageResult::Custom(label)) if label == save => CloseAnswer::Save,
            Answer::Message(MessageResult::Custom(label)) if label == discard => CloseAnswer::DontSave,
            Answer::Unavailable(_) => {
                self.save_sheet = None;
                if let Some(doc) = self.close_guard.as_ref().and_then(|g| g.current()).copied() {
                    self.ask_close(ctx, doc);
                }
                return true;
            }
            _ => CloseAnswer::Cancel,
        };
        self.answer_close(ctx, answer, false);
        ctx.request_repaint();
        true
    }

    /// Saves `doc`, then lets the guard go on. The save may finish on a later frame (the user
    /// choosing where); a failed or cancelled one ends the whole operation.
    fn save_for_guard(&mut self, ctx: &egui::Context, doc: DocId) {
        let Some(index) = self.asking_tab(doc) else {
            if let Some(step) = self.close_guard.as_mut().map(|g| g.saved()) {
                self.run_guard_step(ctx, step);
            }
            return;
        };
        // Bring the document forward: what's typed in its form is committed and saved with it,
        // and a field that rejects the value is shown where the user can fix it.
        self.active = Some(index);
        // `save_then` returns false both for a save that waits for the user and for one that did
        // not start, so the failure end is its `failed` continuation, never the return value.
        self.save_then(ctx, index, SaveTarget::InPlace, move |app, ctx| app.guard_saved(ctx, doc), move |app, ctx| app.guard_save_failed(ctx, doc));
    }

    /// The save `doc`'s question waited for failed or was cancelled: the guard ends the whole
    /// operation and the document stays open.
    fn guard_save_failed(&mut self, ctx: &egui::Context, doc: DocId) {
        if self.close_guard.as_ref().and_then(|g| g.current()) != Some(&doc) {
            return;
        }
        let Some(step) = self.close_guard.as_mut().map(|g| g.save_failed()) else { return };
        self.run_guard_step(ctx, step);
    }

    /// Whether a quit is waiting on the user's answers.
    pub(crate) fn quitting(&self) -> bool {
        self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Quit)
    }

    /// The save `doc`'s question waited for was written: its tab closes and the guard goes on.
    /// An OCR review started meanwhile holds the close as it holds a new one.
    fn guard_saved(&mut self, ctx: &egui::Context, doc: DocId) {
        let current = self.close_guard.as_ref().and_then(|g| g.current()) == Some(&doc);
        if let Some(i) = self.asking_tab(doc) {
            if self.hold_close_for_ocr_review(i) {
                if current {
                    self.end_close_guard(ctx, false);
                }
                return;
            }
            self.close_tab(i);
        }
        if !current {
            return;
        }
        let Some(step) = self.close_guard.as_mut().map(|g| g.saved()) else { return };
        self.run_guard_step(ctx, step);
    }

    /// Closes `doc`'s tab without saving (a revert keeps the tab and goes back to the saved file).
    /// Whether an OCR review held it.
    fn discard_for_guard(&mut self, ctx: &egui::Context, doc: DocId) -> bool {
        let Some(index) = self.asking_tab(doc) else { return false };
        if self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Revert) {
            self.active = Some(index);
            self.revert_active(ctx);
            return false;
        }
        if self.hold_close_for_ocr_review(index) {
            return true;
        }
        self.close_tab(index);
        false
    }

    /// The guard is done. A finished quit closes the window, which asks `close_requested` again
    /// and finds nothing left at risk; a quit that ended cancelled or held is called off.
    fn end_close_guard(&mut self, ctx: &egui::Context, finished: bool) {
        // An earlier save can finish after a replacement question opened or its answer was queued.
        if let Some(id) = self.close_guard_dialog.take() {
            self.dialogs.cancel_by_id(ctx, id);
            let _ = self.dialogs.take_by_id::<HostedUnsavedChangesDialog>(id);
        }
        // Keep the completed quit until the window closes: settings still need the session saved
        // before the guard closed its documents.
        if finished && self.close_guard.as_ref().is_some_and(|guard| guard.scope() == CloseScope::Quit) {
            close_root_window(ctx);
            return;
        }
        let Some(guard) = self.close_guard.take() else { return };
        if guard.scope() != CloseScope::Quit {
            return;
        }
        self.session_keeper.quit_cancelled();
    }

    /// Whether leaving would lose work: a document with unsaved changes, or an OCR review not yet
    /// accepted or rejected. The browser's reload warning and the embedding page (`host_dirty`)
    /// both hear this.
    pub(crate) fn work_at_risk(&self) -> bool {
        self.first_dirty().is_some() || self.ocr_review_index().is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft::host::{AppInfo, Host, ManualJobs, ScriptedFiles};
    use craft::ui::dialog::HostedUnsavedChangesDialog;
    use craft::ui::shell::embed::CloseDecision;

    use crate::PdfCraftApp;

    fn app() -> PdfCraftApp {
        let info = AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };
        let host = Host::builder(info).jobs(Arc::new(ManualJobs::new())).files(Arc::new(ScriptedFiles::new())).build();
        let wake = craft::host::Wake::none();
        let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::SystemClipboard::new());
        let (intake, _) = craft::platform::open::FileIntake::new(wake.clone());
        let watch = craft::platform::watch::FileWatch::new(wake.clone());
        PdfCraftApp::with_host(Arc::new(host), crate::AppServices::new(wake, clipboard, None, None, intake, watch))
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quitting_retires_an_open_or_answered_revert_before_asking_by_sheet() {
        use craft::dialogs::{Answer, Dialogs, MessageResult};
        for answered in [true, false] {
            let ctx = egui::Context::default();
            let mut app = app();
            let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
            app.open_bytes(&ctx, "draft.pdf", None, bytes.to_vec()).unwrap();
            assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
            let mut sheet = Dialogs::new(app.wake.clone());
            sheet.set_override(Some(Box::new(|_| Answer::Message(MessageResult::Custom(tl!("Cancel").to_owned())))));
            app.save_sheet = Some(sheet);
            app.request_revert(&ctx);
            let id = app.close_guard_dialog.unwrap();
            assert!(app.dialogs.is_open::<HostedUnsavedChangesDialog>());
            if answered {
                assert!(app.dialogs.confirm::<HostedUnsavedChangesDialog>(&ctx));
            }
            assert!(!app.request_quit(&ctx));
            app.close_guard_pass(&ctx);
            assert_eq!(app.views.len(), 1);
            assert!(app.has_unsaved_work(0));
            assert!(app.native_close_pending());
            assert!(app.close_guard_dialog.is_none());
            assert!(app.dialogs.take_by_id::<HostedUnsavedChangesDialog>(id).is_none());
            assert_eq!(app.close_requested(&ctx), CloseDecision::Hold);
            assert!(!app.dialogs.is_open::<HostedUnsavedChangesDialog>());
            app.save_sheet.as_mut().unwrap().show_pending::<eframe::Frame>(None);
            app.close_guard_pass(&ctx);
            assert!(!app.modal_open());
            assert!(app.close_guard.is_none());
            assert_eq!(app.views.len(), 1);
            assert!(app.has_unsaved_work(0));
        }
    }

    fn draft_with_signature(ctx: &egui::Context) -> PdfCraftApp {
        use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style};

        let mut app = app();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(ctx, "draft.pdf", None, bytes.to_vec()).unwrap();
        let id = app.views[0].id;
        let shape = Shape::Signature { strokes: vec![vec![[10.0, 40.0], [40.0, 70.0], [70.0, 40.0]]] };
        let signature = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() };
        assert!(app.apply_edit(ctx, Edit::AddAnnotation(signature)));
        app.placed_signatures.insert(id);
        app
    }

    #[test]
    fn cancelling_signature_lock_retires_a_replacement_quit_question_and_its_answer() {
        for answered in [false, true] {
            let ctx = egui::Context::default();
            let mut app = draft_with_signature(&ctx);
            app.request_close_tab(&ctx, 0);
            assert!(app.dialogs.confirm::<HostedUnsavedChangesDialog>(&ctx));
            app.close_guard_pass(&ctx);
            let lock = app.prompts.lock_signatures.unwrap();
            assert!(!app.request_quit(&ctx));
            let quit = app.close_guard_dialog.unwrap();
            if answered {
                assert!(app.dialogs.confirm_by_id(&ctx, quit));
            }
            assert!(app.dialogs.cancel_by_id(&ctx, lock));
            app.prompts_pass(&ctx);
            assert!(app.close_guard.is_none());
            assert!(!app.dialogs.is_open::<HostedUnsavedChangesDialog>());
            assert!(app.dialogs.take_by_id::<HostedUnsavedChangesDialog>(quit).is_none());
            assert!(app.has_unsaved_work(0));
            assert!(!app.request_quit(&ctx));
            app.close_guard_pass(&ctx);
            assert!(app.quitting() && app.dialogs.is_open::<HostedUnsavedChangesDialog>());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_save_sheet_keeps_its_button_labels_when_the_language_changes() {
        use crate::i18n;
        use craft::dialogs::{Answer, Dialogs, MessageButtons, MessageResult, Request};
        use craft::quit::CloseAnswer::{Cancel, DontSave, Save};

        let language = i18n::fixture_lang("x-save-sheet", "\tSave\tSpeichern\n\tDon't save\tNicht speichern\n\tCancel\tAbbrechen\n");
        let results = [Save, DontSave, Cancel].map(|choice| {
            let ctx = egui::Context::default();
            let mut app = draft_with_signature(&ctx);
            let mut sheet = Dialogs::new(app.wake.clone());
            sheet.set_override(Some(Box::new(move |request| {
                let Request::Message(message) = request else { panic!("expected a save question") };
                let MessageButtons::YesNoCancelCustom(save, discard, cancel) = &message.buttons else { panic!("expected three labels") };
                let label = match choice {
                    Save => save,
                    DontSave => discard,
                    Cancel => cancel,
                };
                Answer::Message(MessageResult::Custom(label.clone()))
            })));
            app.save_sheet = Some(sheet);
            i18n::set_current(language);
            app.request_close_tab(&ctx, 0);
            app.save_sheet.as_mut().unwrap().show_pending::<eframe::Frame>(None);
            app.set_option(&ctx, "language", "en").unwrap();
            i18n::set_current(i18n::Lang::from_pref(&app.language));
            app.close_guard_pass(&ctx);
            (app.pending_lock.is_some(), app.views.is_empty())
        });
        assert_eq!(results, [(true, false), (false, true), (false, false)]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cancelling_signature_lock_releases_the_close_and_keeps_the_signature() {
        use craft::dialogs::{Answer, Dialogs, MessageResult};
        use craft::ui::dialog::{PromptChoice, StandardPrompt};

        for button in [true, false] {
            let ctx = egui::Context::default();
            let mut app = draft_with_signature(&ctx);
            let id = app.views[0].id;
            let mut sheet = Dialogs::new(app.wake.clone());
            sheet.set_override(Some(Box::new(|_| Answer::Message(MessageResult::Custom(tl!("Save").to_owned())))));
            app.save_sheet = Some(sheet);
            app.request_close_tab(&ctx, 0);
            app.save_sheet.as_mut().unwrap().show_pending::<eframe::Frame>(None);
            app.close_guard_pass(&ctx);
            let prompt = app.prompts.lock_signatures.unwrap();
            assert!(app.pending_lock.is_some());
            if button {
                app.dialogs.get_mut_by_id::<StandardPrompt>(prompt).unwrap().set_choice(PromptChoice::Cancel);
                assert!(app.dialogs.confirm_by_id(&ctx, prompt));
            } else {
                assert!(app.dialogs.cancel_by_id(&ctx, prompt));
            }
            app.prompts_pass(&ctx);
            assert!(app.pending_lock.is_none());
            assert!(app.close_guard.is_none());
            assert!(!app.modal_open());
            assert_eq!(app.views[0].id, id);
            assert!(app.has_unsaved_work(0));
            assert!(app.placed_signatures.contains(&id));
            assert!(!app.request_quit(&ctx));
            assert!(app.quitting());
            assert_eq!(app.save_sheet.as_ref().unwrap().queued(), 1);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn control_can_cancel_a_dirty_quit_even_when_a_sheet_is_available() {
        use craft::automation::{ControlChannel, ControlRequest};
        use serde_json::json;

        let ctx = egui::Context::default();
        let mut app = app();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "draft.pdf", None, bytes.to_vec()).unwrap();
        assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        app.save_sheet = Some(craft::dialogs::Dialogs::new(app.wake.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        app.attach_control(ControlChannel::new(rx), None);
        let (quit, response) = ControlRequest::new("ui.quit", json!({}));
        tx.send(quit).unwrap();
        app.control_logic(&ctx);
        assert_eq!(response.try_recv().unwrap()["result"]["needs_confirmation"], true);
        assert!(app.dialogs.is_open::<HostedUnsavedChangesDialog>());
        assert_eq!(app.save_sheet.as_ref().unwrap().queued(), 0);
        let (cancel, response) = ControlRequest::new("ui.dialog.cancel", json!({"dialog": "top"}));
        tx.send(cancel).unwrap();
        app.control_logic(&ctx);
        assert_eq!(response.try_recv().unwrap()["ok"], true);
        app.close_guard_pass(&ctx);
        assert!(app.close_guard.is_none());
        assert!(!app.modal_open());
        assert_eq!(app.views.len(), 1);
        assert!(app.has_unsaved_work(0));

        app.request_close_tab(&ctx, 0);
        let prompt = app.close_guard_dialog.unwrap();
        let (quit, response) = ControlRequest::new("ui.quit", json!({}));
        tx.send(quit).unwrap();
        app.control_logic(&ctx);
        let reply = response.try_recv().unwrap();
        let error = reply["error"].as_str().unwrap();
        assert!(error.contains("close question") && !error.contains("sheet"), "{error}");
        assert_eq!(app.close_guard_dialog, Some(prompt));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quit_during_save_as_waits_for_the_save_then_can_be_retried() {
        use craft::automation::{ControlChannel, ControlRequest};
        use craft::dialogs::{Answer, Dialogs, MessageResult};
        use craft::host::Picked;

        for save in [false, true] {
            let ctx = egui::Context::default();
            let files = Arc::new(ScriptedFiles::held());
            let host = Host::builder(crate::APP_INFO).jobs(Arc::new(ManualJobs::new())).files(files.clone()).build();
            let mut app = PdfCraftApp::for_unit_tests_on(Arc::new(host));
            let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
            for name in ["first.pdf", "second.pdf"] {
                app.open_bytes(&ctx, name, None, bytes.to_vec()).unwrap();
                assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
            }
            let first = app.views[0].id;
            let mut sheet = Dialogs::new(app.wake.clone());
            sheet.set_override(Some(Box::new(|_| Answer::Message(MessageResult::Custom(tl!("Save").to_owned())))));
            app.save_sheet = Some(sheet);
            app.request_close_tab(&ctx, 1);
            app.save_sheet.as_mut().unwrap().show_pending::<eframe::Frame>(None);
            app.close_guard_pass(&ctx);
            assert!(app.pending_save.is_some());
            let (tx, rx) = std::sync::mpsc::channel();
            app.attach_control(ControlChannel::new(rx), None);
            let quit = |app: &mut PdfCraftApp| {
                let (request, response) = ControlRequest::new("ui.quit", serde_json::Value::Null);
                tx.send(request).unwrap();
                app.control_logic(&ctx);
                response.try_recv().unwrap()
            };
            let reply = quit(&mut app);
            assert_eq!(reply["ok"], false);
            let error = reply["error"].as_str().unwrap();
            assert!(error.contains("retry") && error.contains("save") && !error.contains("sheet"), "{error}");
            assert!(app.pending_save.is_some());
            assert_eq!(app.close_guard.as_ref().unwrap().current(), Some(&app.views[1].id));
            let path = std::env::temp_dir().join("second.pdf");
            let answer = if save { Picked::Saved { path: path.clone(), file_type: None } } else { Picked::Cancelled };
            assert!(files.answer(answer).is_some());
            app.save_flow_pass(&ctx);
            assert!(app.close_guard.is_none());
            assert_eq!(app.views[0].id, first);
            assert!(app.has_unsaved_work(0));
            if save {
                assert!(files.file(&path).unwrap().starts_with(b"%PDF"));
                assert_eq!(app.views.len(), 1);
            } else {
                assert!(files.file(&path).is_none());
                assert!(app.has_unsaved_work(1));
            }
            assert_eq!(quit(&mut app)["result"]["needs_confirmation"], true);
            assert!(app.dialogs.is_open::<HostedUnsavedChangesDialog>());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quit_during_a_save_sheet_cannot_discard_the_other_document() {
        use craft::dialogs::{Answer, Dialogs, MessageResult};
        let ctx = egui::Context::default();
        let mut app = app();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        for name in ["first.pdf", "second.pdf"] {
            app.open_bytes(&ctx, name, None, bytes.to_vec()).unwrap();
            assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        }
        let first = app.views[0].id;
        let mut sheet = Dialogs::new(app.wake.clone());
        sheet.set_override(Some(Box::new(|_| Answer::Message(MessageResult::Custom(tl!("Don't save").to_owned())))));
        app.save_sheet = Some(sheet);
        app.request_close_tab(&ctx, 1);
        let (tx, rx) = std::sync::mpsc::channel();
        app.attach_control(craft::automation::ControlChannel::new(rx), None);
        let (quit, response) = craft::automation::ControlRequest::new("ui.quit", serde_json::Value::Null);
        tx.send(quit).unwrap();
        app.control_logic(&ctx);
        let reply = response.try_recv().unwrap();
        assert_eq!(reply["ok"], false);
        let error = reply["error"].as_str().unwrap();
        assert!(error.contains("retry") && error.contains("sheet"), "{error}");
        assert!(!app.request_quit(&ctx));
        assert_eq!(app.close_guard.as_ref().unwrap().current(), Some(&app.views[1].id));
        assert!(app.modal_open());
        app.save_sheet.as_mut().unwrap().show_pending::<eframe::Frame>(None);
        app.close_guard_pass(&ctx);
        assert_eq!(app.views.len(), 1);
        assert_eq!(app.views[0].id, first);
        assert!(app.has_unsaved_work(0));
        assert!(!app.modal_open());
    }

    /// The window's close is held, and the quit question asked, while a document has unsaved
    /// changes; a clean one closes.
    #[test]
    fn the_window_close_holds_while_work_is_at_risk_and_closes_when_clean() {
        let mut app = app();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&egui::Context::default(), "a.pdf", None, bytes.to_vec()).unwrap();
        assert_eq!(app.close_requested(&egui::Context::default()), CloseDecision::Close, "nothing to lose");
        assert!(!app.dialogs.is_open::<HostedUnsavedChangesDialog>());
        assert!(app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        assert_eq!(app.close_requested(&egui::Context::default()), CloseDecision::Hold, "unsaved changes hold the close");
        assert!(app.dialogs.is_open::<HostedUnsavedChangesDialog>(), "and the question is asked");
        assert_eq!(app.views.len(), 1);
    }
}
