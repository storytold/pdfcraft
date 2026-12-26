use super::error::{Result, ToolError, failed};
use super::{Automation, Path, PathBuf, file_access};

impl Automation {
    // ---- paths -------------------------------------------------------------------------------

    /// Resolve a user-supplied path, enforcing the root (if any). `for_write` allows a file that
    /// does not exist yet (its nearest existing ancestor must be inside the root).
    ///
    /// Every path outside the root gets the same refusal, so a confined client can't learn what
    /// exists out there (#136): `..` is resolved by name first, another network share or device
    /// namespace is refused without touching it, and the deepest existing ancestor (links
    /// followed) must be inside the root before anything about the rest is reported.
    pub(crate) fn resolve(&self, path: &str, for_write: bool) -> Result<PathBuf> {
        let access = if for_write { file_access::Access::Write } else { file_access::Access::Read };
        self.resolve_for(path, access, for_write)
    }

    /// [`resolve`](Self::resolve) with the kind of access named, for the places where a file that
    /// is only read may still be missing (a path checked up front, whose absence is reported per
    /// file later). The automation roots, if any, get the last word.
    pub(crate) fn resolve_for(&self, path: &str, access: file_access::Access, may_be_missing: bool) -> Result<PathBuf> {
        let target = self.resolve_in_root(path, may_be_missing)?;
        self.check_roots(path, &target, access)?;
        Ok(target)
    }

    /// Hold `target`, which `path` named, to the automation read or write root. Always passes
    /// without roots.
    pub(crate) fn check_roots(&self, path: &str, target: &Path, access: file_access::Access) -> Result<()> {
        match &self.roots {
            Some(roots) => roots.check_path(path, target, access).map_err(failed),
            None => Ok(()),
        }
    }

    /// Open `path`, which [`resolve`](Self::resolve) allowed for `access`, to read it. With a root
    /// on Linux that is [`open_confined`](Self::open_confined); otherwise it is opened by path.
    pub(crate) fn open_input(&self, path: &Path, access: file_access::Access) -> std::io::Result<std::fs::File> {
        self.open_confined(path, access, false).unwrap_or_else(|| std::fs::File::open(path))
    }

    /// Open `path` inside the root that confines `access`: a link another program swapped in there
    /// since `path` was checked can't lead out of it (#1114). The links in `path` are resolved first
    /// and none inside the root is followed after that, so one that stays inside works. `nonblocking`
    /// opens a FIFO without waiting for its writer. `None` without a root, and on systems other than
    /// Linux, which check a path and then open it.
    #[cfg(target_os = "linux")]
    pub(crate) fn open_confined(&self, path: &Path, access: file_access::Access, nonblocking: bool) -> Option<std::io::Result<std::fs::File>> {
        let confined = self.root.is_some() || self.roots.is_some();
        confined.then(|| self.open_real(&path.canonicalize()?, access, nonblocking))
    }

    /// Open `real`, a path just resolved to one without links, if it is inside `--root` and the root
    /// for `access`. No link is followed from the outermost root around it, the other automation root
    /// included: a program that can write there can swap the folders on the way to an inner root.
    #[cfg(target_os = "linux")]
    fn open_real(&self, real: &Path, access: file_access::Access, nonblocking: bool) -> std::io::Result<std::fs::File> {
        let (read, write) = self.roots.as_deref().map_or((None, None), |roots| (roots.read_root(), roots.write_root()));
        let granted = match access {
            file_access::Access::Read => read,
            file_access::Access::Write => write,
        };
        let inside = |root: Option<&Path>| root.is_some_and(|root| real.starts_with(root));
        let allowed = (self.root.is_none() || inside(self.root.as_deref())) && (self.roots.is_none() || inside(granted));
        let around = [self.root.as_deref(), read, write].into_iter().flatten().filter_map(|root| Some((root, real.strip_prefix(root).ok()?)));
        match around.min_by_key(|(root, _)| root.as_os_str().len()) {
            Some((root, below)) if allowed => open_below(root, below, nonblocking),
            _ => Err(left_the_root()),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn open_confined(&self, _: &Path, _: file_access::Access, _: bool) -> Option<std::io::Result<std::fs::File>> {
        None
    }

    fn resolve_in_root(&self, path: &str, for_write: bool) -> Result<PathBuf> {
        let p = Path::new(path);
        let Some(root) = &self.root else { return Ok(p.to_path_buf()) };
        let outside = || failed(format!("{path} is outside the allowed directory {}", root.display()));
        let joined = lexical(&root.join(p)).ok_or_else(outside)?;
        // Followed one name at a time first: nothing outside the root or its own parent folders is
        // looked up, not even to see whether it exists. What can't be followed inside the root is
        // said below. Made absolute the way Windows reads it first: it drops a folder name's
        // trailing dot (`in.` is `in`), but `follow` looks names up below `\\?\` folders, where it
        // doesn't.
        let as_read = std::path::absolute(&joined).map_err(|_| outside())?;
        if matches!(file_access::follow(path, &as_read, root), file_access::Toward::Outside) {
            return Err(outside());
        }
        let mut existing = joined.as_path();
        let mut rest = Vec::new();
        while !existing.exists() {
            if existing.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(outside()); // a broken link: going on would tell whether its target exists
            }
            match (existing.file_name(), existing.parent()) {
                (Some(name), Some(parent)) => {
                    rest.push(name);
                    existing = parent;
                }
                _ => return Err(outside()), // not even a drive or share that exists
            }
        }
        let mut real = existing.canonicalize().map_err(|_| outside())?;
        if !real.starts_with(root) {
            return Err(outside());
        }
        if !rest.is_empty() && !for_write {
            // Missing, below a folder inside the root: say where it was looked for, so a path
            // written for another working directory can be corrected (#1890), and otherwise
            // why, as the system reports it. `joined` is under the root, so naming it reveals
            // nothing outside.
            real = joined.canonicalize().map_err(|e| {
                let (looked, root) = (joined.display(), root.display());
                match e.kind() {
                    std::io::ErrorKind::NotFound => failed(format!("{path} not found (looked for {looked}, --root {root})")),
                    _ => failed(format!("{path}: {e} (looked for {looked}, --root {root})")),
                }
            })?;
            if !real.starts_with(root) {
                return Err(outside()); // it appeared, as a link out, since the check above
            }
            return Ok(real);
        }
        real.extend(rest.iter().rev());
        Ok(real)
    }
}

/// The refusal for a path that was inside its root when it was checked and isn't when it is opened.
#[cfg(target_os = "linux")]
fn left_the_root() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "automation path rejected: it no longer leads inside the allowed folder")
}

/// Open the file at `below` (plain names only) in the folder `root` for reading. Each folder is
/// opened from the one before it without following a link, so no link another program swaps in
/// below `root` meanwhile leads out of it.
#[cfg(target_os = "linux")]
fn open_below(root: &Path, below: &Path, nonblocking: bool) -> std::io::Result<std::fs::File> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    use rustix::io::Errno;
    use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
    let open = |at: BorrowedFd, name: &std::ffi::OsStr, flags: OFlags| -> std::io::Result<OwnedFd> {
        openat(at, name, flags | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).map_err(|e| match e {
            Errno::LOOP | Errno::NOTDIR => left_the_root(),
            e => e.into(),
        })
    };
    // The root itself is a folder, not a file to read.
    let (Some(folders), Some(file)) = (below.parent(), below.file_name()) else { return Err(Errno::ISDIR.into()) };
    // O_PATH: going through a folder takes no permission to list it.
    let mut at = open(CWD, root.as_os_str(), OFlags::PATH | OFlags::DIRECTORY)?;
    for folder in folders {
        at = open(at.as_fd(), folder, OFlags::PATH | OFlags::DIRECTORY)?;
    }
    let wait = if nonblocking { OFlags::NONBLOCK } else { OFlags::empty() };
    open(at.as_fd(), file, OFlags::RDONLY | wait).map(std::fs::File::from)
}

/// `path` with `.` and `..` resolved by name, before the filesystem is consulted (Windows does
/// the same, and so does joining onto a canonical root there). `None` if a `..` would climb
/// above the start of the path.
pub(crate) fn lexical(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut parts: Vec<Component> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                _ => return None,
            },
            other => parts.push(other),
        }
    }
    Some(parts.iter().collect())
}

/// The file `name` inside `dir`, where `name` comes from a document or an argument: separators,
/// colons (a Windows drive or stream) and control characters become `_`, and a name of only dots
/// gets a leading `_`, so it is one plain file name and can't lead out of `dir`.
pub(crate) fn child(dir: &Path, name: &str) -> PathBuf {
    let mut safe: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':') || c.is_control() { '_' } else { c }).collect();
    if safe.chars().all(|c| c == '.') {
        safe.insert(0, '_');
    }
    dir.join(safe)
}

/// `<stem>.pdf` in `dir`, or `<stem> (2).pdf` and so on when that name is taken; an error when
/// every one of them is (never a name that is taken: writing there would replace that file). A name
/// is taken by any entry, a link that leads nowhere included, which `exists()` misses (#9430).
pub(crate) fn unused(dir: &Path, stem: &str) -> Result<PathBuf> {
    output_names(dir, stem).find(|p| p.symlink_metadata().is_err()).ok_or_else(|| no_unused_name(dir, stem))
}

/// The names [`unused`] picks from, in order: `<stem>.pdf`, then `<stem> (2).pdf` to `(9999)`.
pub(crate) fn output_names<'a>(dir: &'a Path, stem: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    std::iter::once(child(dir, &format!("{stem}.pdf"))).chain((2..10_000u32).map(move |n| child(dir, &format!("{stem} ({n}).pdf"))))
}

/// The error for every one of [`output_names`] taken.
pub(crate) fn no_unused_name(dir: &Path, stem: &str) -> ToolError {
    failed(format!("{}: no unused output name available for {stem}", dir.display()))
}

/// Largest input file a tool reads into memory (512 MiB, matching `doc_batch`).
pub(crate) const MAX_INPUT: u64 = 512 * 1024 * 1024;

/// Read a resolved input file of at most [`MAX_INPUT`] bytes without buffering past the cap.
pub(crate) fn read_input_bytes(auto: &Automation, path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = auto.open_input(path, file_access::Access::Read)?;
    if file.metadata().is_ok_and(|m| m.is_file() && m.len() > MAX_INPUT) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "input exceeds 512 MiB"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_INPUT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "input exceeds 512 MiB"));
    }
    Ok(bytes)
}

pub(crate) fn read_input(auto: &Automation, path: &Path) -> Result<Vec<u8>> {
    read_input_bytes(auto, path).map_err(|e| failed(format!("{}: {e}", path.display())))
}

/// Write and sync a temporary file in the same directory, then rename over the target.
/// This flushes staged contents; it does not promise parent-directory durability after a
/// power loss. Filesystems that refuse sync cause the save to fail before publication.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    // A folder can't be replaced, and staging beside it could land outside the root: "." names
    // the root itself, whose parent isn't ours to write in.
    if path.is_dir() {
        return Err(failed(format!("{}: is a folder, not a file", path.display())));
    }
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    path.file_name().ok_or_else(|| failed(format!("{}: not a file path", path.display())))?;
    std::fs::create_dir_all(dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
    // The writer itself is the framework's, shared with the desktop app and the CLI (#2166): the
    // staging file is written, flushed (delayed writeback failures surface before the
    // destination is replaced or a document marked clean), closed and renamed; a failure at any
    // step removes it and leaves the destination as it was.
    craft::atomic::atomic_write(path, bytes).map_err(|e| failed(format!("{}: {e}", path.display())))
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod open_confined_tests {
    use super::{Automation, open_below};
    use crate::file_access::{Access, AutomationRoots};
    use std::io::{ErrorKind, Read as _};
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::Path;

    /// `root/sub/a` and `outside/a`, in a fresh folder.
    fn folders() -> tempfile::TempDir {
        let base = tempfile::tempdir().unwrap();
        for dir in ["root/sub", "outside"] {
            std::fs::create_dir_all(base.path().join(dir)).unwrap();
            std::fs::write(base.path().join(dir).join("a"), dir).unwrap();
        }
        base
    }

    fn text(mut file: std::fs::File) -> String {
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        text
    }

    /// The path is resolved before it is opened, so a link can still be swapped in after that: the
    /// open itself follows none, neither a folder's nor the file's, wherever it leads.
    #[test]
    fn the_open_itself_follows_no_link() {
        let base = folders();
        let root = base.path().join("root");
        symlink(base.path().join("outside"), root.join("away")).unwrap();
        symlink(base.path().join("outside/a"), root.join("sub/leak")).unwrap();
        assert_eq!(text(open_below(&root, Path::new("sub/a"), false).unwrap()), "root/sub");
        for link in ["away/a", "sub/leak"] {
            assert_eq!(open_below(&root, Path::new(link), false).unwrap_err().kind(), ErrorKind::PermissionDenied, "{link}");
        }
        assert_eq!(open_below(&root, Path::new("sub/none"), false).unwrap_err().kind(), ErrorKind::NotFound, "no link, just no file");
        symlink(&root, base.path().join("to-root")).unwrap();
        assert!(open_below(&base.path().join("to-root"), Path::new("sub/a"), false).is_err(), "the root became a link");
    }

    /// What opened before still does: a link that stays inside the root, and a file in a folder
    /// that can be entered but not listed. The root itself is a folder, not a file.
    #[test]
    fn paths_that_stay_inside_the_root_open() {
        let base = folders();
        let root = base.path().join("root").canonicalize().unwrap();
        symlink("sub", root.join("alias")).unwrap();
        std::fs::set_permissions(root.join("sub"), std::fs::Permissions::from_mode(0o311)).unwrap();
        let auto = Automation::new().with_root(&root).unwrap();
        assert_eq!(text(auto.open_input(&root.join("alias/a"), Access::Read).unwrap()), "root/sub");
        assert_eq!(auto.open_input(&root, Access::Read).unwrap_err().kind(), ErrorKind::IsADirectory);
        std::fs::set_permissions(root.join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A root inside the other automation root isn't reached through a link swapped in on the way to
    /// it, once the path is resolved.
    #[test]
    fn no_link_is_followed_on_the_way_to_an_inner_root() {
        let base = folders();
        let (root, deep) = (base.path().join("root"), base.path().join("root/sub/deep"));
        for dir in [&deep, &base.path().join("outside/deep")] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("a"), "deep").unwrap();
        }
        let real = deep.join("a").canonicalize().unwrap();
        let reader = Automation::new().with_automation_roots(AutomationRoots::new(Some(&deep), Some(&root)).unwrap());
        let writer = Automation::new().with_automation_roots(AutomationRoots::new(Some(&root), Some(&deep)).unwrap());
        let open = || [reader.open_real(&real, Access::Read, false), writer.open_real(&real, Access::Write, false)];
        assert!(open().iter().all(|file| file.is_ok()));
        std::fs::rename(root.join("sub"), root.join("was")).unwrap();
        symlink(base.path().join("outside"), root.join("sub")).unwrap();
        for file in open() {
            assert_eq!(file.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
    }

    /// With `--root` and the automation roots both set, a file must be inside both, whichever is
    /// the inner one; a root that was left out opens nothing.
    #[test]
    fn a_file_opens_only_inside_every_root() {
        let base = folders();
        let (root, sub) = (base.path().join("root"), base.path().join("root/sub"));
        std::fs::write(root.join("b"), "root").unwrap();
        for (cli_root, read_root) in [(&root, &sub), (&sub, &root)] {
            let roots = AutomationRoots::new(Some(read_root), None).unwrap();
            let auto = Automation::new().with_root(cli_root).unwrap().with_automation_roots(roots);
            assert_eq!(text(auto.open_input(&sub.join("a"), Access::Read).unwrap()), "root/sub");
            for (file, access) in [("b", Access::Read), ("sub/a", Access::Write)] {
                assert_eq!(auto.open_input(&root.join(file), access).unwrap_err().kind(), ErrorKind::PermissionDenied, "{file}");
            }
        }
    }
}

#[cfg(test)]
mod unused_name_tests {
    use super::unused;

    /// With every numbered name taken, there is no name to write to: an error, never the taken
    /// first name (a separate conversion wrote over it).
    #[test]
    fn no_unused_name_is_an_error_not_a_taken_name() {
        let dir = std::env::temp_dir().join(format!("pc-unused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.pdf"), "keep").unwrap();
        assert_eq!(unused(&dir, "a").unwrap(), dir.join("a (2).pdf"));
        for n in 2..10_000 {
            std::fs::write(dir.join(format!("a ({n}).pdf")), "").unwrap();
        }
        assert!(unused(&dir, "a").is_err());
        assert_eq!(std::fs::read_to_string(dir.join("a.pdf")).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A link that leads nowhere is an entry all the same: writing there would replace it, so the
    /// next name is the unused one.
    #[test]
    fn a_dangling_link_takes_its_name() {
        let dir = std::env::temp_dir().join(format!("pc-unused-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(dir.join("nowhere.pdf"), dir.join("a.pdf")).is_ok();
        // A junction, which Windows makes without Developer Mode or elevation; its separators
        // rebuilt as `\` (cmd reads `/x` as a switch).
        #[cfg(windows)]
        let linked = {
            let (link, target): (std::path::PathBuf, std::path::PathBuf) =
                (dir.join("a.pdf").components().collect(), dir.join("nowhere").components().collect());
            std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(link).arg(target).output().is_ok_and(|o| o.status.success())
        };
        #[cfg(not(any(unix, windows)))]
        let linked = false;
        if !linked {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        assert_eq!(unused(&dir, "a").unwrap(), dir.join("a (2).pdf"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
