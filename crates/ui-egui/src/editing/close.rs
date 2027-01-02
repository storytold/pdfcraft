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
        // Once per tab, one after the other: split view shows a document in two, and both close.
        // One question is for both (`run_guard_step`).
        let tabs: Vec<DocId> = self.views.iter().map(|v| v.id).collect();
        let unsaved = self.dirty_documents().into_iter().flat_map(|doc| tabs.iter().copied().filter(move |tab| *tab == doc)).collect();
        self.begin_close(ctx, CloseScope::Close, unsaved);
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
    /// one still asking; a quit it replaces is called off.
    pub(crate) fn begin_close(&mut self, ctx: &egui::Context, scope: CloseScope, docs: Vec<DocId>) {
        let Some(first) = docs.first().copied() else { return };
        if self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Quit) {
            self.session_keeper.quit_cancelled();
        }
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
        if self.hold_for_any_ocr_review() {
            if self.close_guard.as_ref().is_some_and(|g| g.scope() == CloseScope::Quit) {
                self.close_guard = None;
                self.session_keeper.quit_cancelled();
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
        let Some(result) = self.dialogs.take::<HostedUnsavedChangesDialog>() else { return };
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
                    // Without anything to save, the document was answered for without a question (`ask_close`).
                    let asked = self.asking_tab(doc).is_some_and(|i| self.has_unsaved_work(i));
                    if self.discard_for_guard(ctx, doc) {
                        self.end_close_guard(ctx, false);
                        return;
                    }
                    let Some(guard) = self.close_guard.as_mut() else { return };
                    step = guard.discarded();
                    // Close all: the document's other tab. The answer was about the document, with what is
                    // typed in any tab of it, as Save writes it all. Asked again, Save would write the
                    // changes just declined.
                    if step == GuardStep::Ask(doc) && (asked || self.asking_tab(doc).is_none_or(|i| !self.has_unsaved_typing(i))) {
                        step = GuardStep::Discard(doc);
                    }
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
            // craft-libs now fixes the buttons' words, order and keys on every platform, so the app
            // sets only the title and the message.
            dialog.title(crate::i18n::fmt(template, &[("name", &shown)])).message(tl!("Your changes will be lost if you don't save them."))
        };
        self.close_guard_dialog = Some(self.dialogs.open(HostedUnsavedChangesDialog::new(dialog)));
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
        self.close_guard_dialog = None;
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

    use craft::host::{AppInfo, Host, ManualJobs, Picked, ScriptedFiles};
    use craft::quit::{CloseAnswer, CloseScope};
    use craft::ui::dialog::HostedUnsavedChangesDialog;
    use craft::ui::shell::embed::CloseDecision;
    use pdfcraft_engine::DocId;

    use crate::PdfCraftApp;

    fn app() -> PdfCraftApp {
        app_over(Arc::new(ScriptedFiles::new()))
    }

    /// [`app`] whose file service answers the pickers.
    fn app_over(files: Arc<ScriptedFiles>) -> PdfCraftApp {
        let info = AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };
        let host = Host::builder(info).jobs(Arc::new(ManualJobs::new())).files(files).build();
        let wake = craft::host::Wake::none();
        let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::SystemClipboard::new());
        let (intake, _) = craft::platform::open::FileIntake::new(wake.clone());
        let watch = craft::platform::watch::FileWatch::new(wake.clone());
        PdfCraftApp::with_host(Arc::new(host), crate::AppServices::new(wake, clipboard, None, None, intake, watch))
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

    /// Opens two edited documents, `a.pdf` in both panes of split view (the first and last tab), with
    /// text being typed in the tabs `typed_in`. Returns their ids.
    fn edited_and_split(app: &mut PdfCraftApp, ctx: &egui::Context, typed_in: &[usize]) -> [DocId; 2] {
        use crate::content_ui::{TextDraft, default_style};
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        for name in ["a.pdf", "b.pdf"] {
            app.open_bytes(ctx, name, None, bytes.to_vec()).unwrap();
            assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 180 }));
        }
        app.active = Some(0);
        app.toggle_split(ctx);
        let (a, b) = (app.views[0].id, app.views[1].id);
        assert_eq!(app.views.iter().map(|v| v.id).collect::<Vec<_>>(), [a, b, a]);
        for &i in typed_in {
            let top = if i == 0 { 20.0 } else { 80.0 };
            app.views[i].session.content.draft = Some(TextDraft::new(0, None, [20.0, top, 120.0, top + 20.0], format!("Typed {i}"), default_style()));
        }
        [a, b]
    }

    /// Close all with an unsaved document in both panes of split view closes both of its tabs. It
    /// used to close one and leave the document open. One question is about the document and what is
    /// typed in either tab.
    #[test]
    fn close_all_closes_a_document_shown_in_both_panes() {
        let ctx = egui::Context::default();
        for typed_in in [&[][..], &[0], &[2], &[0, 2]] {
            let mut app = app();
            let [a, b] = edited_and_split(&mut app, &ctx, typed_in);
            app.close_all(&ctx);
            assert_eq!(app.views.len(), 3, "nothing closes before the answer");
            // The tab in use, the second pane's, is the first one closed.
            let mut asked = Vec::new();
            while let Some(doc) = app.close_guard.as_ref().and_then(|g| g.current().copied()) {
                asked.push(doc);
                assert!(asked.len() <= 3, "the questions end");
                app.answer_close(&ctx, CloseAnswer::DontSave, false);
            }
            assert_eq!(asked, [a, b], "typing in {typed_in:?}");
            assert!(app.views.is_empty(), "every tab closed, typing in {typed_in:?}");
        }

        let mut app = app();
        edited_and_split(&mut app, &ctx, &[0, 2]);
        app.close_all(&ctx);
        app.answer_close(&ctx, CloseAnswer::Cancel, false);
        assert_eq!(app.views.len(), 3, "Cancel closes nothing");
        assert_eq!(app.views.iter().filter(|v| v.session.content.draft.is_some()).count(), 2);
    }

    /// A tab with nothing to save closes without a question, and that is no answer about what is typed
    /// in the document's other tab.
    #[test]
    fn typing_is_asked_about_when_the_other_tab_had_nothing_to_save() {
        use crate::content_ui::{TextDraft, default_style};
        let ctx = egui::Context::default();
        let mut app = app();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "a.pdf", None, bytes.to_vec()).unwrap();
        app.toggle_split(&ctx);
        let a = app.views[0].id;
        assert_eq!((app.views.len(), app.active), (2, Some(1)));
        app.views[0].session.content.draft = Some(TextDraft::new(0, None, [20.0, 20.0, 120.0, 40.0], "Typed".into(), default_style()));
        app.begin_close(&ctx, CloseScope::Close, vec![a, a]);
        assert_eq!(app.views.len(), 1, "the tab in use had nothing to save");
        assert_eq!(app.close_guard.as_ref().and_then(|g| g.current()), Some(&a), "the typing is asked about");
        app.answer_close(&ctx, CloseAnswer::DontSave, false);
        assert!(app.views.is_empty());
    }

    /// Close all, then Save, with text being typed in both panes: one save writes both texts, and
    /// both tabs close without another question about them.
    #[test]
    fn close_all_saves_the_typing_of_both_panes() {
        let ctx = egui::Context::default();
        let out = std::path::PathBuf::from("close-all.pdf");
        let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: out.clone(), file_type: None }]));
        let mut app = app_over(files.clone());
        let [_, b] = edited_and_split(&mut app, &ctx, &[0, 2]);
        app.close_all(&ctx);
        app.answer_close(&ctx, CloseAnswer::Save, false);
        app.save_flow_pass(&ctx);
        assert_eq!(app.views.iter().map(|v| v.id).collect::<Vec<_>>(), [b], "both tabs closed");
        assert_eq!(app.close_guard.as_ref().and_then(|g| g.current()), Some(&b), "the next document is asked about");

        let written = files.file(&out).expect("the file was written");
        app.open_bytes(&ctx, "again.pdf", None, written).unwrap();
        let mut texts: Vec<String> = Vec::new();
        for added in app.session.docs().last().unwrap().added() {
            if let pdfcraft_engine::AddedContent::Text(text) = &added.content {
                texts.push(text.text.clone());
            }
        }
        texts.sort();
        assert_eq!(texts, ["Typed 0", "Typed 2"]);
    }
}
