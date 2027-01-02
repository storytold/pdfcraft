//! File ▸ Open next / previous PDF in folder: scan the active document's folder off the UI
//! thread, then open its neighbor. A clean tab is replaced; one with unsaved work stays open.

use super::PdfCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::state::FolderStepDone;
#[cfg(not(target_arch = "wasm32"))]
use craft::host::queue::Priority;

/// Whether a text field has the keys, as the runtime's key stage defines typing: a craft text stop
/// (an editor part included) or an egui text edit.
#[cfg(not(target_arch = "wasm32"))]
fn text_has_keys(ctx: &egui::Context) -> bool {
    ctx.text_edit_focused()
        || craft::ui::runtime::focus::focused_rec(ctx).is_some_and(|rec| rec.stop.text || rec.stop.keys.owner == craft::behavior::OwnerClass::Text)
}

impl PdfCraftApp {
    /// Steps to the next or previous PDF on Ctrl+Shift+→ / ← before the runtime routes the key.
    /// The page view claims the arrows with Cmd and Ctrl (alone or with Shift) as page-turn nudges,
    /// focused or with nothing focused, so the key stage gives the press to the canvas and never
    /// offers the chord to the catalog's keymap. The command's own bindings (the user's overrides
    /// included) are matched here; a text field, dialog or covering screen keeps the key, as the
    /// keymap leaves it to a text field (`in_text` false).
    pub(crate) fn take_folder_nav_keys(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use craft::keymap::{Chord, Platform, PressKind};
            use craft::ui::runtime::commands::{CommandRef, bindings};
            const NEXT: &str = "file.open_next_in_folder";
            const PREVIOUS: &str = "file.open_previous_in_folder";
            if self.covers_pages() || text_has_keys(ctx) {
                return;
            }
            let platform = Platform::of_egui(ctx.os());
            let chords = |id: &str| -> Vec<Chord> {
                bindings(ctx, &CommandRef::new(id))
                    .into_iter()
                    .filter(|binding| binding.trigger.press == PressKind::Single)
                    .map(|binding| binding.trigger.chord)
                    .collect()
            };
            let next = chords(NEXT);
            let previous = chords(PREVIOUS);
            let mut step: Option<&'static str> = None;
            raw.events.retain(|event| {
                let egui::Event::Key { key, pressed, repeat, modifiers, .. } = event else { return true };
                let hit = |chords: &[Chord]| chords.iter().any(|chord| craft::keymap::egui::matches(chord, *key, modifiers, platform));
                let command = if hit(&next) {
                    Some(NEXT)
                } else if hit(&previous) {
                    Some(PREVIOUS)
                } else {
                    None
                };
                let Some(command) = command else { return true };
                // A held key's repeats go with the press, without stepping on.
                if *pressed && !*repeat && step.is_none() {
                    step = Some(command);
                }
                false
            });
            if let Some(command) = step {
                self.execute(ctx, command);
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (ctx, raw);
    }

    /// Start a step to the next PDF in the active document's folder (`forward`) or the previous one.
    pub(crate) fn step_folder(&mut self, forward: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some((index, id)) = self.active_ids() else { return };
            let Some(path) = self.session.get(id).and_then(|doc| doc.path.clone()) else {
                self.notify_tr("This document isn't saved in a folder");
                return;
            };
            // An agent's step starts only while its folders allow reading the document's file,
            // and the scan and the open it leads to keep that guard.
            let guard = crate::agent_scope::current();
            if let Some(guard) = &guard
                && let Err(refused) = guard(std::path::Path::new(&path), crate::agent_scope::FileUse::Read)
            {
                self.notify(refused);
                return;
            }
            // One scan at a time; a second keypress while it runs has nothing newer to ask for.
            if self.folder_step_jobs.contains(&()) {
                return;
            }
            let source_view = self.views[index].view_key();
            let replace_clean = (!self.has_unsaved_work(index)).then_some(source_view);
            let current = std::path::PathBuf::from(path);
            self.folder_step_jobs.submit((), Priority::VISIBLE, move |_| FolderStepDone {
                forward,
                source_view,
                replace_clean,
                guard,
                result: pdfcraft_engine::folder_nav::neighbor(&current, forward),
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = forward;
            self.notify_tr("Opening the next PDF in a folder needs the desktop app");
        }
    }

    /// Open the neighbor a finished folder scan found, or say why it found none.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_folder_step(&mut self) {
        let mut latest = None;
        while let Some(finished) = self.folder_step_jobs.try_recv() {
            latest = Some(finished.result);
        }
        let Some(done) = latest else { return };
        match done.result {
            Ok(Some(next)) => {
                // The view the keypress stepped from was closed while the folder was read: nothing left to step from.
                if !self.views.iter().any(|view| view.view_key() == done.source_view) {
                    return;
                }
                // Replace only if the source view was clean when asked and still is when the neighbor opens.
                let replace = done
                    .replace_clean
                    .filter(|&key| self.views.iter().position(|view| view.view_key() == key).is_some_and(|index| !self.has_unsaved_work(index)));
                let next = next.to_string_lossy().into_owned();
                // The open runs here, after the scan job, under the guard the step started with.
                let outcome = crate::agent_scope::confine(done.guard.as_ref(), || self.open_path_replacing(&next, replace));
                if let crate::state::OpenOutcome::Failed(reason) = outcome {
                    self.notify(reason);
                }
            }
            Ok(None) => self.notify_tr(if done.forward { "This is the last PDF in its folder" } else { "This is the first PDF in its folder" }),
            Err(pdfcraft_engine::FolderError::NoFolder) => self.notify_tr("This document isn't saved in a folder"),
            Err(pdfcraft_engine::FolderError::Read { folder, source }) => {
                self.notify_fmt("Couldn't read {folder}: {e}", &[("folder", &folder.to_string_lossy()), ("e", &source.to_string())])
            }
            Err(pdfcraft_engine::FolderError::TooMany { folder, limit }) => self.notify_fmt(
                "The folder {folder} has more than {limit} entries",
                &[("folder", &folder.to_string_lossy()), ("limit", &limit.to_string())],
            ),
        }
    }
}
