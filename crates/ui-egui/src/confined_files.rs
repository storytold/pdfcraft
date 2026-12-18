//! The window's file service, held to the agent folders in force ([`crate::agent_scope`]).
//!
//! The window saves through the host's file service (Save, Save As, exports) and answers file
//! picks there (`ui.pick`). [`ConfinedFiles`] checks every such path while an agent's request or
//! the input it queued is handled, so an agent in the open window reaches only the agent folders.
//! Outside those nothing changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::host::{FileError, Files, PendingPick, PickId, PickKind, PickRequest, Picked, WriteIntent};

use crate::agent_scope::{self, FileUse};

/// Save As remembers its destination independently of Open and Save a Copy.
pub(crate) const SAVE_AS_PURPOSE: &str = "document.save-as";

/// `inner`, with every path checked against the agent folders in force on the calling thread.
pub struct ConfinedFiles {
    inner: Arc<dyn Files>,
    /// Whether the save panel joins a save's suggested name onto its folder and treats the
    /// result as a folder: rfd on macOS (#10265). [`Self::new`] sets it by platform; tests
    /// choose either behavior.
    joins_save_name: bool,
}

impl ConfinedFiles {
    /// Wraps the window's file service.
    pub fn new(inner: Arc<dyn Files>) -> Self {
        Self::with_save_panel(inner, cfg!(target_os = "macos"))
    }

    /// [`Self::new`] with the save panel's behavior given: `joins_save_name` is true where the
    /// panel appends a save's name to its folder (rfd on macOS, before PolyMeilex/rfd#114).
    pub(crate) fn with_save_panel(inner: Arc<dyn Files>, joins_save_name: bool) -> Self {
        Self { inner, joins_save_name }
    }
}

fn check(path: &Path, use_: FileUse) -> Result<(), FileError> {
    agent_scope::check(path, use_).map_err(FileError::Other)
}

/// `request`, without a suggested save name the macOS panel would mistake for a folder
/// (#10265). rfd 0.17.2 on macOS appends the name to the starting folder and gives
/// `NSSavePanel` the result as its directory URL; when that path is an existing file macOS
/// answers "The operation couldn't be completed. Not a directory" and saves nothing. Left off,
/// the panel opens in the folder itself. A folder of that name is not the failing case (the
/// panel opens inside it), and the check is a snapshot: a file created before the panel opens
/// can still fail, as only the panel decides then. `last` is the folder the service remembers
/// for the request's purpose, used when the request names none; `joins` is whether this
/// platform's panel joins the two (true for rfd on macOS, the panel for fewer than two types;
/// the in-app chooser a `fallback` request asks for sets them apart everywhere).
fn without_joined_save_name(mut request: PickRequest, last: Option<&Path>, joins: bool) -> PickRequest {
    if !joins || request.kind != PickKind::Save || request.filters.len() >= 2 || request.fallback {
        return request;
    }
    let collides = request.file_name.as_deref().is_some_and(|name| {
        request.directory.as_deref().or(last).or(request.default_directory.as_deref()).is_some_and(|dir| dir.join(name).is_file())
    });
    if collides {
        request.file_name = None;
    }
    request
}

impl Files for ConfinedFiles {
    fn pick(&self, mut request: PickRequest) -> PickId {
        let last = self.inner.last_folder(&request.purpose);
        // The shared save flow proposes the document's own folder. For Save As, prefer
        // the destination of the last answered Save As while it is still available.
        if request.purpose == SAVE_AS_PURPOSE
            && let Some(folder) = last.as_ref()
            && check(folder, FileUse::Read).is_ok()
            && folder.is_dir()
        {
            request.directory = Some(folder.clone());
        }
        request = without_joined_save_name(request, last.as_deref(), self.joins_save_name);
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

    /// A Save request as the save flow builds it: the folder (when known) and a suggested name.
    fn save_request(directory: Option<&Path>, name: &str) -> PickRequest {
        PickRequest { directory: directory.map(Path::to_path_buf), ..PickRequest::save("document.save-as").file_name(name) }
    }

    #[test]
    fn a_macos_save_panel_gets_no_name_that_is_a_file_in_its_folder() {
        let dir = temp("joined-name");
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();

        let fixed = without_joined_save_name(save_request(Some(&dir), "contract.pdf"), None, true);

        assert_eq!(fixed.directory.as_deref(), Some(dir.as_path()), "the folder is kept: the panel opens beside the document");
        assert_eq!(fixed.file_name, None, "contract.pdf is a file there, and rfd would give NSSavePanel that file as a folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_in_app_chooser_keeps_the_name() {
        let dir = temp("fallback");
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();

        let kept = without_joined_save_name(save_request(Some(&dir), "contract.pdf").fallback(true), None, true);

        assert_eq!(kept.file_name.as_deref(), Some("contract.pdf"), "the in-app chooser sets folder and name apart");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_remembered_or_first_time_folder_counts_as_the_start() {
        let dir = temp("remembered");
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();

        // The service starts in the purpose's remembered folder when the request names none.
        let remembered = without_joined_save_name(save_request(None, "contract.pdf"), Some(&dir), true);
        assert_eq!(remembered.file_name, None);

        // Or in the request's first-time folder.
        let mut first = save_request(None, "contract.pdf");
        first.default_directory = Some(dir.clone());
        assert_eq!(without_joined_save_name(first, None, true).file_name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_macos_save_panel_keeps_a_name_that_names_nothing() {
        let dir = temp("free-name");

        let kept = without_joined_save_name(save_request(Some(&dir), "copy.pdf"), None, true);

        assert_eq!(kept.directory.as_deref(), Some(dir.as_path()));
        assert_eq!(kept.file_name.as_deref(), Some("copy.pdf"), "nothing there to mistake for a folder");

        // Two or more types go to craft-dialogs' own panel, which sets folder and name apart.
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();
        let two = PickRequest {
            directory: Some(dir.clone()),
            ..PickRequest::save("document.save-as").file_name("contract.pdf").filter("PDF", &["pdf"]).filter("Text", &["txt"])
        };
        assert_eq!(without_joined_save_name(two, None, true).file_name.as_deref(), Some("contract.pdf"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn other_systems_keep_the_folder_and_name() {
        let dir = temp("no-join");
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();

        let kept = without_joined_save_name(save_request(Some(&dir), "contract.pdf"), None, false);

        assert_eq!(kept.directory.as_deref(), Some(dir.as_path()));
        assert_eq!(kept.file_name.as_deref(), Some("contract.pdf"), "only the macOS rfd panel joins the name onto the folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The service's remembered folder is joined with the name too, even when the request names
    /// no folder: a name that is a file there is left off (#10265).
    #[test]
    fn the_services_remembered_folder_counts_as_the_start() {
        use craft::dialogs::{Answer, service::FileService};
        use craft::host::Wake;
        use craft::ui::dialog::DialogHost;

        let dir = temp("service-remembered");
        let saved = dir.join("report.csv");
        std::fs::write(&saved, b"a,b").unwrap();
        let (service, mut panels) = FileService::scripted(Wake::none(), [Answer::Saved { path: saved.clone(), filter: None }]);
        let files = ConfinedFiles::with_save_panel(Arc::new(service), true);
        let mut dialogs = DialogHost::new();
        let first = files.pick(PickRequest::save("export.data").file_name("report.csv"));
        panels.pump_with::<eframe::Frame>(&mut dialogs, None);
        assert_eq!(files.take_answer(first), Some(Picked::Saved { path: saved, file_type: None }));
        assert_eq!(files.last_folder("export.data"), Some(dir.clone()), "the service remembers the folder it saved in");

        let second = files.pick(PickRequest::save("export.data").file_name("report.csv"));
        let pending = files.pending_pick().expect("the second pick waits");
        assert_eq!(pending.request.directory, None, "the request names no folder: the remembered one is the start");
        assert_eq!(pending.request.file_name, None, "report.csv is a file in that folder");
        files.forget(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nameless_saves_and_other_picks_are_unchanged() {
        let dir = temp("nameless");

        let nameless = PickRequest::save("document.save-as").directory(dir.clone());
        assert_eq!(without_joined_save_name(nameless.clone(), None, true), nameless);

        // The Open request names a file that exists: without the kind guard it would be taken for a folder.
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();
        let open = PickRequest::open("document").file_name("contract.pdf").directory(dir.clone());
        assert_eq!(without_joined_save_name(open.clone(), None, true), open, "an open pick opens a file, not a folder");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
