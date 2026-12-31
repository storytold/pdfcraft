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

/// Whether `a` and `b` name one file: equal paths, paths that resolve to the same place, or paths
/// that are one file on disk, which is what a hard link is ([`same_inode`]). A missing path names
/// no file on disk.
pub(crate) fn same_identity(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let resolved = (resolved_path(a), resolved_path(b));
    if resolved.0.is_some() && resolved.0 == resolved.1 {
        return true;
    }
    same_inode(a, b)
}

/// The place `path` names, for comparing names. An existing file is resolved in full. A missing
/// one (removed after it was opened, say) is named by its absolute spelling with the folder it is
/// in resolved, so a relative and an absolute spelling of the same name still agree. `None` when
/// neither can be read.
fn resolved_path(path: &Path) -> Option<PathBuf> {
    if let Ok(resolved) = path.canonicalize() {
        return Some(resolved);
    }
    let absolute = std::path::absolute(path).ok()?;
    let name = absolute.file_name()?;
    absolute.parent()?.canonicalize().ok().map(|dir| dir.join(name))
}

/// Whether `a` and `b` are one file on disk, whatever their names: the same device and inode on
/// Unix, the same volume serial number and file index on Windows. Both names of a hard link have
/// both. A path that names no file is not the same file as anything.
pub(crate) fn same_inode(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        same_file::is_same_file(a, b).unwrap_or(false)
    }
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
pub(crate) fn read_input_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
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

pub(crate) fn read_input(path: &Path) -> Result<Vec<u8>> {
    read_input_bytes(path).map_err(|e| failed(format!("{}: {e}", path.display())))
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

/// The device and inode of the file at `path` (links followed): the identity a replacement re-reads
/// at its rename. `None` where the path names no file. Only Unix reads it: keeping a Windows file
/// identity across the rename would need a handle held open through it, so there the replacement
/// checks the content and the name instead.
#[cfg(unix)]
pub(crate) fn file_key(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// [`file_key`] where no file key is read (Windows, see there).
#[cfg(not(unix))]
pub(crate) fn file_key(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// How many names the file at `path` has (Unix hard links). `None` where that is not read.
#[cfg(unix)]
pub(crate) fn link_count(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.nlink())
}

/// [`link_count`] where hard links are not read.
#[cfg(not(unix))]
pub(crate) fn link_count(_path: &Path) -> Option<u64> {
    None
}

/// Whether `other` is another hard link to the file `own` names: the same file on disk under a
/// name that does not resolve to the same place (a symbolic link resolves there, so is not one).
pub(crate) fn hard_link_alias(own: &Path, other: &Path) -> bool {
    if !same_inode(own, other) {
        return false;
    }
    match (own.canonicalize(), other.canonicalize()) {
        (Ok(x), Ok(y)) => x != y,
        // A name that cannot be resolved is not shown to be the same place: it counts as another name.
        _ => true,
    }
}

/// Publishes `bytes` as a new file at `path`, which must not exist when it is published: the
/// bytes are staged beside it and linked into place, which fails when an entry is there by then
/// (one made after the existence check included). Where that link is impossible the error is
/// returned; nothing falls back to a replacing rename.
pub(crate) fn publish_new_output(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
    // A filesystem that cannot make the link (no hard links, say) fails here with the path named.
    match crate::batch::write_new_first(dir, [path.to_path_buf()], bytes).map_err(|e| failed(format!("{}: {e}", path.display())))? {
        Some(_) => Ok(()),
        None => Err(failed(format!("{}: appeared after it was checked; not overwritten (save to a new path)", path.display()))),
    }
}

/// The new files one tool call has published so far. Dropped without [`OutputBatch::commit`] (a
/// later file failed, or the call returned early), it removes them, so a retry finds their names
/// free. A file is removed only while it is still the file published there (same device and
/// inode): one another writer put in its place is kept. Where the file identity is not read (not
/// Unix), nothing is removed, since nothing can be shown to be the file this call made.
#[derive(Default)]
pub(crate) struct OutputBatch {
    made: Vec<(PathBuf, Option<(u64, u64)>)>,
}

impl OutputBatch {
    /// Records `path`, which this call has just published as a new file.
    pub(crate) fn adopt(&mut self, path: &Path) {
        self.made.push((path.to_path_buf(), file_key(path)));
    }

    /// Keeps every file in the batch: nothing is removed when it is dropped.
    pub(crate) fn commit(mut self) {
        self.made.clear();
    }
}

impl Drop for OutputBatch {
    fn drop(&mut self) {
        for (path, key) in &self.made {
            if key.is_some() && file_key(path) == *key {
                // Best effort: a file that can't be removed stays, and the error reported is the publish's.
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Publishes each `(path, bytes)` as a new file, in order, through `publish`, all or none of them
/// (see [`OutputBatch`]): when one fails, the files published before it are removed and the error
/// is returned.
pub(crate) fn publish_all(outputs: &[(PathBuf, &[u8])], mut publish: impl FnMut(&Path, &[u8]) -> Result<()>) -> Result<()> {
    let mut batch = OutputBatch::default();
    for &(ref path, bytes) in outputs {
        publish(path.as_path(), bytes)?;
        batch.adopt(path.as_path());
    }
    batch.commit();
    Ok(())
}

/// Replaces the file at `path` with `bytes`, as an atomic rename, after `check` has accepted the
/// file: `check` runs before the staging file is made and again right before the rename, and an
/// error it returns stops the write with the destination unchanged. A window between that last
/// check and the rename is not excluded: another writer that changes the file inside it is not
/// seen (no lock is taken on the destination).
pub(crate) fn publish_replacing(path: &Path, bytes: &[u8], check: &dyn Fn(&Path) -> std::io::Result<()>) -> Result<()> {
    if path.is_dir() {
        return Err(failed(format!("{}: is a folder, not a file", path.display())));
    }
    craft::atomic::atomic_write_checked(path, |f| std::io::Write::write_all(f, bytes), check).map_err(|e| failed(format!("{}: {e}", path.display())))
}

/// The publish step of a save: replaces the file under `check` when the target existed at the
/// check, and writes a new file otherwise.
pub(crate) fn publish_output(path: &Path, bytes: &[u8], check: Option<&dyn Fn(&Path) -> std::io::Result<()>>) -> Result<()> {
    match check {
        Some(check) => publish_replacing(path, bytes, check),
        None => publish_new_output(path, bytes),
    }
}

#[cfg(test)]
mod publish_tests {
    use super::*;

    /// A destination that another writer creates after the existence check is refused, its bytes
    /// survive, and the staging file is removed.
    #[test]
    fn a_destination_created_after_the_check_is_refused_and_keeps_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.pdf");
        std::fs::write(&path, b"other writer").unwrap();
        let error = publish_new_output(&path, b"mine").unwrap_err().to_string();
        assert!(error.contains("appeared after it was checked"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"other writer");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no staging file is left behind");
    }

    /// A new file is written when nothing is there.
    #[test]
    fn a_new_output_is_written_when_the_name_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.pdf");
        publish_new_output(&path, b"mine").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
    }

    /// A later file that cannot be published removes the earlier files of its batch, and only those:
    /// the name that was taken keeps its bytes, and a retry publishes once the name is free.
    #[test]
    fn a_failed_later_file_removes_the_earlier_files_of_its_batch() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("a.pdf"), dir.path().join("b.pdf"));
        let outputs = [(first.clone(), &b"one"[..]), (second.clone(), &b"two"[..])];
        let mut calls = 0;
        // Another writer takes the second name just before it is published.
        let rival = |p: &Path, bytes: &[u8]| {
            calls += 1;
            if calls == 2 {
                std::fs::write(&second, b"theirs").unwrap();
            }
            publish_new_output(p, bytes)
        };
        assert!(publish_all(&outputs, rival).is_err());
        assert!(!first.exists(), "the earlier file this batch made is removed");
        assert_eq!(std::fs::read(&second).unwrap(), b"theirs", "the file another writer made is kept");
        std::fs::remove_file(&second).unwrap();
        publish_all(&outputs, publish_new_output).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
    }

    /// A file another writer puts in place of one the batch made is not removed when the batch fails.
    #[test]
    fn a_batch_keeps_a_file_another_writer_replaced_after_it_was_published() {
        let dir = tempfile::tempdir().unwrap();
        let (made, blocker) = (dir.path().join("made.pdf"), dir.path().join("blocker.pdf"));
        let mut batch = OutputBatch::default();
        publish_new_output(&made, b"mine").unwrap();
        batch.adopt(&made);
        std::fs::write(&blocker, b"theirs").unwrap();
        // The rename gives the name a file with another identity.
        std::fs::rename(&blocker, &made).unwrap();
        drop(batch);
        assert_eq!(std::fs::read(&made).unwrap(), b"theirs");
    }

    /// A batch that is committed keeps its files.
    #[test]
    fn a_committed_batch_keeps_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.pdf");
        let outputs = [(path.clone(), &b"kept"[..])];
        publish_all(&outputs, publish_new_output).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
    }

    /// A replacement whose check refuses leaves the file as it was; one the check accepts replaces it.
    #[test]
    fn a_replacement_the_check_refuses_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.pdf");
        std::fs::write(&path, b"old").unwrap();
        let refuse = |_: &Path| -> std::io::Result<()> { Err(std::io::Error::other("changed on disk")) };
        assert!(publish_replacing(&path, b"new", &refuse).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        let accept = |_: &Path| -> std::io::Result<()> { Ok(()) };
        publish_replacing(&path, b"new", &accept).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    /// Two names for one file are one file; a symbolic link to it resolves to the same place and so
    /// is not a hard link alias.
    #[cfg(unix)]
    #[test]
    fn hard_links_share_an_identity_and_count_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own.pdf");
        let alias = dir.path().join("alias.pdf");
        let link = dir.path().join("link.pdf");
        std::fs::write(&own, b"bytes").unwrap();
        std::fs::hard_link(&own, &alias).unwrap();
        std::os::unix::fs::symlink(&own, &link).unwrap();
        assert!(same_identity(&own, &alias));
        assert!(hard_link_alias(&own, &alias));
        assert!(!hard_link_alias(&own, &link), "a symbolic link is not a hard link");
        assert_eq!(link_count(&own), Some(2));
        assert_eq!(link_count(&link), Some(2), "the link reads the file it names");
    }

    /// An open document's file removed from disk is still named by its relative spelling: the
    /// absolute spelling of the same name is the same place, so a save to it is refused.
    #[test]
    fn a_removed_file_keeps_its_identity_under_a_relative_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("open.pdf");
        std::fs::write(&path, b"x").unwrap();
        let relative = relative_from_cwd(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(relative.is_relative());
        assert!(same_identity(&relative, &path));
        assert!(same_identity(&path, &relative));
        assert!(!same_identity(&relative, &dir.path().join("other.pdf")), "another name is another file");
    }

    /// `target` spelled relative to the current folder, with `..` where the two part ways.
    fn relative_from_cwd(target: &Path) -> PathBuf {
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
        let target = target.canonicalize().unwrap();
        let common = cwd.components().zip(target.components()).take_while(|(a, b)| a == b).count();
        let mut out = PathBuf::new();
        for _ in common..cwd.components().count() {
            out.push("..");
        }
        for part in target.components().skip(common) {
            out.push(part);
        }
        out
    }

    /// A Windows hard link is the same file (volume serial and file index), though its name
    /// differs; a separate file with the same bytes is not.
    #[cfg(windows)]
    #[test]
    fn a_windows_hard_link_is_the_same_file_and_an_equal_copy_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own.pdf");
        let alias = dir.path().join("alias.pdf");
        let copy = dir.path().join("copy.pdf");
        std::fs::write(&own, b"bytes").unwrap();
        std::fs::hard_link(&own, &alias).unwrap();
        std::fs::write(&copy, b"bytes").unwrap();
        assert!(same_identity(&own, &alias));
        assert!(hard_link_alias(&own, &alias));
        assert!(!same_identity(&own, &copy), "two files with equal bytes are two files");
        assert!(!hard_link_alias(&own, &copy));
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
