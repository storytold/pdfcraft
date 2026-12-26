//! File ▸ Open next / previous PDF in folder: scan the active document's folder off the UI
//! thread, then open its neighbor. A clean tab is replaced; one with unsaved work stays open.

use super::PdfCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::state::FolderStepDone;
#[cfg(not(target_arch = "wasm32"))]
use craft::host::queue::Priority;

impl PdfCraftApp {
    /// Start a step to the next PDF in the active document's folder (`forward`) or the previous one.
    pub(crate) fn step_folder(&mut self, forward: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some((index, id)) = self.active_ids() else { return };
            let Some(path) = self.session.get(id).and_then(|doc| doc.path.clone()) else {
                self.notify_tr("This document isn't saved in a folder");
                return;
            };
            // One scan at a time; a second keypress while it runs has nothing newer to ask for.
            if self.folder_step_jobs.contains(&()) {
                return;
            }
            let replace_clean = (!self.has_unsaved_work(index)).then_some(id);
            let current = std::path::PathBuf::from(path);
            self.folder_step_jobs.submit((), Priority::VISIBLE, move |_| FolderStepDone {
                forward,
                source: id,
                replace_clean,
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
        while let Some(done) = self.folder_step_jobs.try_recv() {
            latest = Some(done.result);
        }
        let Some(done) = latest else { return };
        match done.result {
            Ok(Some(next)) => {
                // The source tab was closed while the folder was read: nothing left to step from.
                if !self.views.iter().any(|view| view.id == done.source) {
                    return;
                }
                // Replace only if the source was clean when asked and still is when the neighbor opens.
                let replace = done
                    .replace_clean
                    .filter(|&id| !self.views.iter().position(|view| view.id == id).is_some_and(|index| self.has_unsaved_work(index)));
                let next = next.to_string_lossy().into_owned();
                self.open_path_replacing(&next, replace);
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
