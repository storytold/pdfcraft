//! Reopen the files from the last session (Preferences ▸ Documents and view, #442): which files
//! were open when PdfCraft last closed, the page each showed and the active tab. Local only, like
//! the recent-files list, and kept only while the preference is on.

use craft::platform::session::{self, MAX_DOCUMENTS, Session, SessionDocument};

use crate::{PdfCraftApp, TabGroupId, panes::Place};

/// A file can join a group that already exists, or create one shared with other session opens.
pub(crate) enum OpenGroup {
    Existing((TabGroupId, Place)),
    #[cfg(not(target_arch = "wasm32"))]
    Restored(std::sync::Arc<RestoredGroup>),
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedGroup {
    id: u64,
    title: String,
    color: crate::TabGroupColor,
    collapsed: bool,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct RestoredGroup {
    saved: SavedGroup,
    live: std::sync::OnceLock<TabGroupId>,
}

impl PdfCraftApp {
    pub(crate) fn group_destination(&mut self, group: OpenGroup) -> (TabGroupId, Place) {
        match group {
            OpenGroup::Existing(group) => group,
            #[cfg(not(target_arch = "wasm32"))]
            OpenGroup::Restored(group) => {
                // A missing file, failed open or cancelled password must not create an empty group.
                let id = group.live.get_or_init(|| {
                    let saved = &group.saved;
                    let id = self.create_tab_group(saved.title.clone(), saved.color);
                    if let Some(g) = self.group_mut(id) {
                        g.collapsed = saved.collapsed;
                        g.open_progress = if saved.collapsed { 0.0 } else { 1.0 };
                    }
                    id
                });
                (*id, Place::Main)
            }
        }
    }

    /// The files open now. Documents that were never saved to a file are left out (crash
    /// recovery keeps their unsaved work), and so is everything on the web, which has no paths.
    pub(crate) fn open_session(&self) -> Session {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // PLAN: assumed `DocView::current(&self) -> usize` (pdf-canvas-w11)
            let path = |v: &crate::DocView| self.session.get(v.id).and_then(|d| d.path.as_deref()).map(session::absolute);
            let documents = self
                .first_views()
                .filter_map(|v| {
                    let path = path(v)?;
                    let mut view = serde_json::json!({ "page": v.current() });
                    if let Some(g) = v.group.and_then(|id| self.group(id)) {
                        view["group"] = serde_json::json!(SavedGroup { id: g.id.0, title: g.title.clone(), color: g.color, collapsed: g.collapsed });
                    }
                    Some(SessionDocument { path, window: None, view })
                })
                .take(MAX_DOCUMENTS)
                .collect();
            let active = self.active.and_then(|i| self.views.get(i)).and_then(path);
            Session { documents, active }
        }
        #[cfg(target_arch = "wasm32")]
        Session::default()
    }

    /// What to save as the last session: the files open when the quit began, once the app is
    /// really quitting (unsaved tabs close one by one before that), else the files open now.
    pub(crate) fn session_to_save(&self) -> Session {
        let mut session = self.session_keeper.to_save(self.quitting(), self.open_session());
        // A Save As during the quit moved a document: reopen the file that was saved, not the one
        // it was saved from (the remembered session has the paths from the quit's start).
        if self.quitting() {
            // Each path is looked up once, against the path it had when the quit began: applying
            // the mappings in sequence would let one Save As rewrite another document's entry.
            // The last mapping for a repeated old path wins.
            let remap = |path: &str| self.quit_saved_as.iter().rev().find(|(old, _)| old == path).map(|(_, new)| new.clone());
            for document in &mut session.documents {
                if let Some(new) = remap(document.path.as_str()) {
                    document.path = new;
                }
            }
            if let Some(active) = session.active.as_deref().and_then(remap) {
                session.active = Some(active);
            }
        }
        session
    }

    /// A quit is closing unsaved tabs one by one: remember each document's path now, so a Save As
    /// that moves one can be written back into the remembered session.
    pub(crate) fn note_quit_start(&mut self) {
        // Only once per quit, as `SessionKeeper::quit_started` captures once: a later answer must
        // not drop a Save As already recorded.
        if !self.quit_paths.is_empty() {
            return;
        }
        let paths: Vec<_> = self.first_views().filter_map(|v| Some((v.id, session::absolute(self.session.get(v.id)?.path.as_deref()?)))).collect();
        self.quit_paths = paths;
        self.quit_saved_as.clear();
    }

    /// The quit was called off: what is open from now on is the session again.
    pub(crate) fn forget_quit_session(&mut self) {
        self.session_keeper.quit_cancelled();
        self.quit_paths.clear();
        self.quit_saved_as.clear();
    }

    /// A save during a quit may have moved `doc` (Save As): remember the new path so the session
    /// the quit remembered reopens the file that was saved.
    pub(crate) fn note_quit_save(&mut self, doc: crate::DocId) {
        let Some(new) = self.session.get(doc).and_then(|d| d.path.as_deref()).map(session::absolute) else { return };
        let Some(old) = self.quit_paths.iter().find(|(id, _)| *id == doc).map(|(_, path)| path.clone()) else { return };
        if old != new {
            self.quit_saved_as.push((old, new));
        }
    }

    /// Consume the saved group only for the named launch that replaced its session open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_launch_group(&mut self, path: &str) -> Option<OpenGroup> {
        let file = pdfcraft_engine::open_parameters::split(path, |p| std::path::Path::new(p).is_file()).map(|(file, _)| file);
        let file = std::path::Path::new(file.as_deref().unwrap_or(path));
        let index = self.launch_groups.iter().position(|(saved, _)| craft::platform::open::same_file(std::path::Path::new(saved), file, None))?;
        Some(self.launch_groups.remove(index).1)
    }

    /// The one-time handoff for a restart that installs an update: the files open when the quit
    /// began. Filled in by the exit save; `None` while no update restart waits. `is_installing`
    /// covers the user closing the app while the installer runs; the exit save then still carries
    /// the handoff.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn update_session_for_restart(&self) -> Option<Session> {
        if self.update_restart_pending || self.updater.is_installing() {
            let session = self.session_to_save();
            (!session.documents.is_empty()).then_some(session)
        } else {
            None
        }
    }

    /// At startup, with the preference on: reopen the last session's files at the pages they
    /// showed and bring its active tab forward. Files that are gone are skipped, and so are
    /// `skip` (files the app is about to open anyway, e.g. from the command line) and documents
    /// the Recovery dialog offers, so neither opens twice.
    ///
    /// An update handoff is reopened even when the preference is off, and only once.
    ///
    /// Only one password prompt can wait at a time: the first encrypted file asks for its
    /// password and later ones stay closed (in the recent-files list, if there is one).
    pub fn reopen_last_files(&mut self, skip: &[String]) {
        // Taken even when the handoff wins, so a second call cannot reopen a stale last session.
        let last = std::mem::take(&mut self.last_session);
        #[cfg(not(target_arch = "wasm32"))]
        self.launch_groups.clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let handoff = std::mem::take(&mut self.restart_session);
            if !handoff.documents.is_empty() {
                self.reopen_session(handoff, skip);
                return;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.reopen_last_session {
            self.reopen_session(last, skip);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (last, skip);
    }

    /// Reopen `session`'s files at their pages and bring its active tab forward, skipping `skip`,
    /// recovered documents and files already open.
    #[cfg(not(target_arch = "wasm32"))]
    fn reopen_session(&mut self, session: Session, skip: &[String]) {
        // A launch file may carry open parameters (`a.pdf#page=2`): the file they are for is the one to skip.
        let file = |path: &String| pdfcraft_engine::open_parameters::split(path, |p| std::path::Path::new(p).is_file()).map(|(file, _)| file);
        let skip: Vec<String> = skip.iter().map(|path| file(path).unwrap_or_else(|| path.clone())).map(|path| session::absolute(&path)).collect();
        let recovered: Vec<String> =
            self.recovered.iter().filter_map(|m| m.meta.original.as_ref().map(|p| p.to_string_lossy().into_owned())).collect();
        let is_open = |path: &str| {
            self.views.iter().any(|v| self.session.get(v.id).and_then(|d| d.path.as_deref()).map(session::absolute).as_deref() == Some(path))
        };
        // The opens are queued: each takes the page it showed with it, and only the session's active file comes
        // to the front.
        let mut groups = std::collections::HashMap::new();
        for document in session.to_reopen(&recovered, is_open) {
            let group = document.view.get("group").and_then(|v| serde_json::from_value::<SavedGroup>(v.clone()).ok()).map(|saved| {
                let shared = groups.entry(saved.id).or_insert_with(|| std::sync::Arc::new(RestoredGroup { saved, live: Default::default() }));
                OpenGroup::Restored(std::sync::Arc::clone(shared))
            });
            if skip.contains(&session::absolute(&document.path)) {
                // The launch opens this file once, in front, with the same shared group
                // as its restored siblings. Creating the group still waits for success.
                if let Some(group) = group {
                    self.launch_groups.push((document.path.clone(), group));
                }
                continue;
            }
            let page = document.view["page"].as_u64().and_then(|p| usize::try_from(p).ok()).unwrap_or(0);
            let place = pdfcraft_render::RemoteDestination::Page { page, view: pdfcraft_render::DestView::Top };
            let front = session.active.as_deref().is_none_or(|active| active == document.path);
            self.reopen_path(&document.path, place, front, group);
        }
    }
}
