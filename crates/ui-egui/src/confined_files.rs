//! The window's file service, held to the agent folders in force ([`crate::agent_scope`]).
//!
//! The window saves through the host's file service (Save, Save As, exports) and answers file
//! picks there (`ui.pick`). [`ConfinedFiles`] checks every such path while an agent's request or
//! the input it queued is handled, so an agent in the open window reaches only the agent folders.
//! Outside those nothing changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::host::{FileError, Files, PendingPick, PickId, PickRequest, Picked, WriteIntent};

use crate::agent_scope::{self, FileUse};

/// Save As remembers its destination independently of Open and Save a Copy.
pub(crate) const SAVE_AS_PURPOSE: &str = "document.save-as";

/// `inner`, with every path checked against the agent folders in force on the calling thread.
pub struct ConfinedFiles {
    inner: Arc<dyn Files>,
}

impl ConfinedFiles {
    /// Wraps the window's file service.
    pub fn new(inner: Arc<dyn Files>) -> Self {
        Self { inner }
    }
}

fn check(path: &Path, use_: FileUse) -> Result<(), FileError> {
    agent_scope::check(path, use_).map_err(FileError::Other)
}

impl Files for ConfinedFiles {
    fn pick(&self, mut request: PickRequest) -> PickId {
        // The shared save flow proposes the document's own folder. For Save As, prefer
        // the destination of the last answered Save As while it is still available.
        if request.purpose == SAVE_AS_PURPOSE
            && let Some(folder) = self.inner.last_folder(SAVE_AS_PURPOSE)
            && check(&folder, FileUse::Read).is_ok()
            && folder.is_dir()
        {
            request.directory = Some(folder);
        }
        self.inner.pick(request)
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        self.inner.take_answer(id)
    }

    fn forget(&self, id: PickId) {
        self.inner.forget(id)
    }

    fn pending_pick(&self) -> Option<PendingPick> {
        self.inner.pending_pick()
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        check(path, FileUse::Read)?;
        self.inner.read(path)
    }

    fn read_metadata(&self, path: &Path) -> Result<(bool, u64), FileError> {
        check(path, FileUse::Read)?;
        self.inner.read_metadata(path)
    }

    fn write(&self, path: &Path, bytes: &[u8], intent: WriteIntent) -> Result<bool, FileError> {
        check(path, FileUse::Write)?;
        self.inner.write(path, bytes, intent)
    }

    fn exists(&self, path: &Path) -> bool {
        // A file the folders keep from the request isn't there for it either.
        check(path, FileUse::Read).is_ok() && self.inner.exists(path)
    }

    fn last_folder(&self, purpose: &str) -> Option<PathBuf> {
        self.inner.last_folder(purpose)
    }

    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        self.inner.save(request, bytes)
    }

    fn can_pick(&self) -> bool {
        self.inner.can_pick()
    }

    fn browser_saves(&self) -> bool {
        self.inner.browser_saves()
    }

    fn answer_next(&self, picked: Picked) -> Result<(), FileError> {
        // The pick may be one to open or one the service saves to itself, past `write`: an
        // agent's answer must be a path it may both read and write.
        if agent_scope::confined() {
            for path in picked.paths() {
                check(&path, FileUse::Read)?;
                check(&path, FileUse::Write)?;
            }
        }
        self.inner.answer_next(picked)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use craft::host::NoPickFiles;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pdfcraft-confined-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // The window's own reads, saves and pick answers reach only the agent folders while they are
    // in force, and everything as before outside them.
    #[test]
    fn reads_saves_and_picks_follow_the_folders_in_force() {
        let base = temp("rw");
        let (inside, outside) = (base.join("agents"), base.join("elsewhere"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.pdf"), b"secret").unwrap();
        std::fs::write(inside.join("doc.pdf"), b"doc").unwrap();
        let files = ConfinedFiles::new(Arc::new(NoPickFiles::default()));
        let allowed = inside.clone();
        let guard: agent_scope::Guard =
            Arc::new(move |path, _| if path.starts_with(&allowed) { Ok(()) } else { Err(format!("outside: {}", path.display())) });

        agent_scope::confine(Some(&guard), || {
            assert_eq!(files.read(&inside.join("doc.pdf")).unwrap(), b"doc");
            assert!(files.read(&outside.join("secret.pdf")).is_err(), "a read outside the folders is refused");
            assert!(!files.exists(&outside.join("secret.pdf")), "nor is it there for the request");
            assert_eq!(files.read_metadata(&inside.join("doc.pdf")).unwrap(), (true, 3));
            assert!(files.read_metadata(&outside.join("secret.pdf")).is_err(), "nor is its size told");
            assert!(files.write(&inside.join("out.pdf"), b"pdf", WriteIntent::SaveAs).is_ok());
            assert!(files.write(&outside.join("out.pdf"), b"pdf", WriteIntent::Save).is_err(), "a save outside is refused");
            assert!(files.answer_next(Picked::Paths(vec![outside.join("secret.pdf")])).is_err(), "so is a pick answer");
        });
        assert!(!outside.join("out.pdf").exists());
        // The person at the keyboard: nothing in force.
        assert_eq!(files.read(&outside.join("secret.pdf")).unwrap(), b"secret");
        assert!(files.write(&outside.join("mine.pdf"), b"pdf", WriteIntent::SaveAs).is_ok());
        let _ = std::fs::remove_dir_all(base);
    }
}
