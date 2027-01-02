//! The window's file service, held to the agent folders in force ([`crate::agent_scope`]).
//!
//! The window saves through the host's file service (Save, Save As, exports).
//! [`ConfinedFiles`] checks file paths while handling an agent's request or its queued input.
//! The underlying picker supplies user answers for its own tickets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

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
    next_ticket: AtomicU64,
    tickets: Mutex<BTreeMap<PickId, Option<PickId>>>,
}

impl ConfinedFiles {
    /// Wraps the window's file service.
    pub fn new(inner: Arc<dyn Files>) -> Self {
        Self::with_save_panel(inner, cfg!(target_os = "macos"))
    }

    /// [`Self::new`] with the save panel's behavior given: `joins_save_name` is true where the
    /// panel appends a save's name to its folder (rfd on macOS, before PolyMeilex/rfd#114).
    pub(crate) fn with_save_panel(inner: Arc<dyn Files>, joins_save_name: bool) -> Self {
        Self { inner, joins_save_name, next_ticket: AtomicU64::new(0), tickets: Mutex::new(BTreeMap::new()) }
    }
    // Own the public ticket namespace so refused requests cannot collide with backend tickets.
    fn remember(&self, inner: Option<PickId>) -> PickId {
        let id = PickId(self.next_ticket.fetch_add(1, Ordering::Relaxed));
        self.tickets.lock().unwrap_or_else(|e| e.into_inner()).insert(id, inner);
        id
    }

    fn inner_ticket(&self, id: PickId) -> Option<Option<PickId>> {
        self.tickets.lock().unwrap_or_else(|e| e.into_inner()).get(&id).copied()
    }
}

pub(crate) const AGENT_DIALOG_REFUSAL: &str = "File dialogs must be opened and answered by the person. Use document tools within the agent folders.";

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
/// platform's panel joins the two (true for rfd on macOS). Fewer than two types are assumed to
/// be rfd's joining panel; two or more are assumed to go to craft-dialogs' own panel, which sets
/// folder and name apart - an assumption that every filter is listable (a real file type), so a
/// Save with two filters where one is a wildcard still goes to rfd (no PdfCraft save has such
/// filters today). A `fallback` request goes to the in-app chooser, which sets them apart
/// everywhere and keeps the name; a request that is not a `fallback` one may still end in that
/// chooser when the native panel answers `Unavailable`, and it opens with whatever name is left
/// here. The probe of the joined path is a read of the folder, so it follows the agent folders in
/// force like every other read.
fn without_joined_save_name(mut request: PickRequest, last: Option<&Path>, joins: bool) -> PickRequest {
    if !joins || request.kind != PickKind::Save || request.filters.len() >= 2 || request.fallback {
        return request;
    }
    let collides = request.file_name.as_deref().is_some_and(|name| {
        request
            .directory
            .as_deref()
            .or(last)
            .or(request.default_directory.as_deref())
            .is_some_and(|dir| check(dir, FileUse::Read).is_ok() && dir.join(name).is_file())
    });
    if collides {
        request.file_name = None;
    }
    request
}

impl Files for ConfinedFiles {
    fn pick(&self, mut request: PickRequest) -> PickId {
        if agent_scope::confined() {
            return self.remember(None);
        }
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
        self.remember(Some(self.inner.pick(request)))
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        let answer = match self.inner_ticket(id)? {
            Some(inner) => self.inner.take_answer(inner),
            None => Some(Picked::Unavailable(AGENT_DIALOG_REFUSAL.into())),
        };
        if answer.is_some() {
            self.tickets.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
        answer
    }

    fn take_handles(&self, id: PickId) -> Option<Vec<craft::host::FileHandle>> {
        let inner = self.inner_ticket(id)??;
        let handles = self.inner.take_handles(inner)?;
        self.tickets.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        Some(handles)
    }

    fn forget(&self, id: PickId) {
        let inner = self.tickets.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        if let Some(Some(inner)) = inner {
            self.inner.forget(inner);
        }
    }

    fn pending_pick(&self) -> Option<PendingPick> {
        self.inner.pending_pick()
    }

    fn read_metadata(&self, path: &Path) -> Result<(bool, u64), FileError> {
        check(path, FileUse::Read)?;
        self.inner.read_metadata(path)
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
        if agent_scope::confined() {
            return self.remember(None);
        }
        // The save settles the request's own path, so it gets the same rule as a pick.
        let last = self.inner.last_folder(&request.purpose);
        let request = without_joined_save_name(request, last.as_deref(), self.joins_save_name);
        self.remember(Some(self.inner.save(request, bytes)))
    }

    fn can_pick(&self) -> bool {
        self.inner.can_pick()
    }

    fn browser_saves(&self) -> bool {
        self.inner.browser_saves()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use craft::host::NoPickFiles;

    #[test]
    fn agent_dialog_requests_never_reach_the_file_service() {
        let inner = Arc::new(craft::host::ScriptedFiles::held());
        let files = ConfinedFiles::new(inner.clone());
        let guard: agent_scope::Guard = Arc::new(|_, _| Ok(()));
        agent_scope::confine(Some(&guard), || {
            for request in [PickRequest::open("open"), PickRequest::folder("export"), PickRequest::save("save-as")] {
                let ticket = files.pick(request);
                assert!(matches!(files.take_answer(ticket), Some(Picked::Unavailable(_))));
                assert!(files.take_answer(ticket).is_none(), "refusal is consumed once");
            }
            let ticket = files.save(PickRequest::save("save"), b"fixture".to_vec());
            assert!(matches!(files.take_answer(ticket), Some(Picked::Unavailable(_))));
        });
        assert!(inner.requests().is_empty(), "refused requests never start a chooser or backend work");
        assert!(files.pending_pick().is_none());
    }

    #[test]
    fn refused_and_person_tickets_are_independent() {
        let inner = Arc::new(craft::host::ScriptedFiles::held());
        let files = ConfinedFiles::new(inner.clone());
        let person = files.pick(PickRequest::open("person"));
        let refused = agent_scope::confine(Some(&agent_scope::deny_all()), || files.pick(PickRequest::open("agent")));
        assert_ne!(person, refused);
        assert!(files.pending_pick().is_some_and(|pending| pending.request.purpose == "person"));
        files.forget(refused);
        assert!(files.take_answer(refused).is_none());
        assert!(inner.answer(Picked::Paths(vec![PathBuf::from("person.pdf")])).is_some());
        assert!(matches!(files.take_answer(person), Some(Picked::Paths(paths)) if paths == [PathBuf::from("person.pdf")]));
        assert!(files.pending_pick().is_none());
    }

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pdfcraft-confined-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // The window's reads and saves respect the agent folders while they are in force.
    #[test]
    fn reads_and_saves_follow_the_folders_in_force() {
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
        });
        assert!(!outside.join("out.pdf").exists());
        // The person at the keyboard: nothing in force.
        assert_eq!(files.read(&outside.join("secret.pdf")).unwrap(), b"secret");
        assert!(files.write(&outside.join("mine.pdf"), b"pdf", WriteIntent::SaveAs).is_ok());
        let _ = std::fs::remove_dir_all(base);
    }

    // A file's size is a read of the path: refused outside the agent folders, and answered inside them.
    #[test]
    fn the_size_of_a_file_follows_the_agent_folders() {
        let base = temp("size");
        let (inside, outside) = (base.join("agents"), base.join("elsewhere"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(inside.join("a.bin"), b"12345").unwrap();
        std::fs::write(outside.join("b.bin"), b"12345").unwrap();
        let files = ConfinedFiles::new(Arc::new(NoPickFiles::default()));
        let allowed = inside.clone();
        let guard: agent_scope::Guard =
            Arc::new(move |path, _| if path.starts_with(&allowed) { Ok(()) } else { Err(format!("outside: {}", path.display())) });
        agent_scope::confine(Some(&guard), || {
            assert_eq!(files.read_metadata(&inside.join("a.bin")).unwrap(), (true, 5));
            assert!(files.read_metadata(&outside.join("b.bin")).is_err(), "a size outside the folders is refused");
        });
        assert_eq!(files.read_metadata(&outside.join("b.bin")).unwrap(), (true, 5), "nothing in force: as before");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A Save request as the save flow builds it: the folder (when known) and a suggested name.
    fn save_request(directory: Option<&Path>, name: &str) -> PickRequest {
        PickRequest { directory: directory.map(Path::to_path_buf), ..PickRequest::save("document.save-as").file_name(name) }
    }

    // The existence probe is a read of a path an agent's request controls: outside the agent
    // folders nothing is probed, so the name stays; inside them a collision still drops it.
    #[test]
    fn the_existence_probe_follows_the_agent_folders() {
        let base = temp("probe-scope");
        let (inside, outside) = (base.join("agents"), base.join("elsewhere"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(inside.join("contract.pdf"), b"%PDF").unwrap();
        std::fs::write(outside.join("contract.pdf"), b"%PDF").unwrap();
        let allowed = inside.clone();
        let guard: agent_scope::Guard =
            Arc::new(move |path, _| if path.starts_with(&allowed) { Ok(()) } else { Err(format!("outside: {}", path.display())) });

        agent_scope::confine(Some(&guard), || {
            let outside_request = without_joined_save_name(save_request(Some(&outside), "contract.pdf"), None, true);
            assert_eq!(
                outside_request.file_name.as_deref(),
                Some("contract.pdf"),
                "a folder outside the agent folders is not the request's to probe"
            );
            let inside_request = without_joined_save_name(save_request(Some(&inside), "contract.pdf"), None, true);
            assert_eq!(inside_request.file_name, None, "inside them the collision is still found");
        });
        let _ = std::fs::remove_dir_all(base);
    }

    /// Records what the window's service forwards, for the Save path.
    #[derive(Default)]
    struct Recording {
        saves: std::sync::Mutex<Vec<PickRequest>>,
    }

    impl Files for Recording {
        fn pick(&self, _request: PickRequest) -> PickId {
            PickId(0)
        }

        fn take_answer(&self, _id: PickId) -> Option<Picked> {
            None
        }

        fn forget(&self, _id: PickId) {}

        fn pending_pick(&self) -> Option<PendingPick> {
            None
        }

        fn read(&self, _path: &Path) -> Result<Vec<u8>, FileError> {
            Err(FileError::Unsupported)
        }

        fn write(&self, _path: &Path, _bytes: &[u8], _intent: WriteIntent) -> Result<bool, FileError> {
            Err(FileError::Unsupported)
        }

        fn last_folder(&self, _purpose: &str) -> Option<PathBuf> {
            None
        }

        fn save(&self, request: PickRequest, _bytes: Vec<u8>) -> PickId {
            self.saves.lock().unwrap().push(request);
            PickId(1)
        }

        fn can_pick(&self) -> bool {
            false
        }

        fn browser_saves(&self) -> bool {
            false
        }
    }

    /// `Files::save` gets the same rule as `pick`: the forwarded Save request has no suggested
    /// name the macOS panel would join to an existing file.
    #[test]
    fn a_save_through_the_service_leaves_off_a_colliding_name() {
        let dir = temp("save-forward");
        std::fs::write(dir.join("contract.pdf"), b"%PDF").unwrap();
        let inner = Arc::new(Recording::default());
        let files = ConfinedFiles::with_save_panel(inner.clone(), true);

        files.save(save_request(Some(&dir), "contract.pdf"), b"%PDF".to_vec());
        files.save(save_request(Some(&dir), "copy.pdf"), b"%PDF".to_vec());

        let saves = inner.saves.lock().unwrap();
        assert_eq!(saves.len(), 2);
        assert_eq!(saves[0].file_name, None, "contract.pdf is a file in the folder, and a save joins the name too");
        assert_eq!(saves[1].file_name.as_deref(), Some("copy.pdf"), "a name that names nothing is kept");
        let _ = std::fs::remove_dir_all(&dir);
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
