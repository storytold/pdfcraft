//! Only files with a matching ownership record can expire. Never remove a tree.
use cap_primitives::fs as cap;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PREFIX: &str = "pdfcraft-send-email-v2-";

/// Keep the same directory open from snapshot creation through Outlook handoff.
/// Cloned requests share the capability, including its revocation on refusal.
#[derive(Clone)]
pub struct Staging {
    path: PathBuf,
    dir: Arc<Mutex<Option<File>>>,
    pub(crate) snapshot: Option<Arc<Vec<u8>>>,
}

impl std::fmt::Debug for Staging {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Staging").field("path", &self.path).finish_non_exhaustive()
    }
}

impl PartialEq for Staging {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.dir, &other.dir)
    }
}
impl Eq for Staging {}

fn root_handle(root: &Path) -> io::Result<File> {
    cap::open_ambient_dir(root, cap_primitives::ambient_authority())
}

impl Staging {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// An empty directory has no records for retention to find. Roll it back
    /// immediately if opening it or creating its first file fails.
    pub(crate) fn start(parent: &Path, name: &Path, bytes: &[u8]) -> io::Result<(Self, PathBuf)> {
        let stage = Self::new(parent)?;
        let file = stage.write(name, bytes).inspect_err(|_| stage.close_empty())?;
        Ok((stage, file))
    }

    fn new(parent: &Path) -> io::Result<Self> {
        use std::hash::BuildHasher;
        let root = root_handle(parent)?;
        prune(&root, crate::mail::LEFT_FOR);
        for attempt in 0..16 {
            let nonce = std::hash::RandomState::new().hash_one((std::process::id(), attempt));
            let name = format!("{PREFIX}{nonce:016x}");
            let leaf = Path::new(&name);
            let path = parent.join(leaf);
            #[cfg(unix)]
            let created = {
                use cap::DirBuilderExt;
                let mut options = cap::DirOptions::new();
                options.mode(0o700);
                cap::create_dir(&root, leaf, &options)
            };
            // The Windows helper creates the directory with its owner-only ACL atomically.
            #[cfg(not(unix))]
            let created = crate::mail::create_private_dir(&path);
            match created {
                Ok(()) => {
                    let dir = cap::open_dir_nofollow(&root, leaf).inspect_err(|_| {
                        let _ = cap::remove_dir(&root, leaf);
                    })?;
                    return Ok(Self { path, snapshot: None, dir: Arc::new(Mutex::new(Some(dir))) });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no available email staging folder"))
    }

    pub(crate) fn write(&self, name: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
        if name.file_name() != Some(name.as_os_str()) {
            return Err(io::Error::other("invalid attachment name"));
        }
        let guard = self.dir.lock().map_err(|_| io::Error::other("email staging unavailable"))?;
        let dir = guard.as_ref().ok_or_else(|| io::Error::other("email staging closed"))?;
        // A Unix directory can be renamed while its handle is open. Do not
        // hand the client a pathname that no longer names our directory.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let held = dir.metadata()?;
            let named = self.path.symlink_metadata()?;
            if !named.is_dir() || (held.dev(), held.ino()) != (named.dev(), named.ino()) {
                return Err(io::Error::other("email staging directory was replaced"));
            }
        }
        let out = create(dir, name, bytes)?;
        let saved = cap::Metadata::from_file(&out).and_then(|meta| record(name, &meta));
        drop(out);
        let marker = saved.inspect_err(|_| {
            let _ = cap::remove_file(dir, name);
        })?;
        if let Err(e) = create(dir, &marker, &[]) {
            if current_record(dir, name).as_ref() == Some(&marker) {
                let _ = cap::remove_file(dir, name);
            }
            return Err(e);
        }
        Ok(self.path.join(name))
    }

    pub(crate) fn remove(&self, file: &Path) {
        if let Some(name) = file.file_name()
            && let Ok(guard) = self.dir.lock()
            && let Some(dir) = guard.as_ref()
        {
            remove_recorded(dir, Path::new(name));
        }
    }

    /// The sender refused before starting. Release even a test sender's cloned handle.
    pub fn discard(&self, file: &Path) {
        self.remove(file);
        self.close_empty();
    }

    fn close_empty(&self) {
        if let Ok(mut guard) = self.dir.lock()
            && let Some(dir) = guard.take()
        {
            let _ = cap::remove_open_dir(dir);
        }
    }
}

fn create(dir: &File, name: &Path, bytes: &[u8]) -> io::Result<File> {
    let mut opts = cap::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    cap::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut out = cap::open(dir, name, &opts)?;
    if let Err(e) = out.write_all(bytes) {
        drop(out);
        let _ = cap::remove_file(dir, name);
        return Err(e);
    }
    Ok(out)
}

// The marker carries no document data. A change to the hash format leaves old
// files alone. Filenames from disk are never interpreted as paths from a manifest.
fn record(name: &Path, meta: &cap::Metadata) -> io::Result<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    name.as_os_str().hash(&mut hash);
    // A replacement may have the same name and length. Include the identity
    // of the file we actually wrote, without storing or reading its contents.
    meta.len().hash(&mut hash);
    #[cfg(unix)]
    {
        use cap::MetadataExt;
        (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(&mut hash);
    }
    #[cfg(windows)]
    {
        use cap::MetadataExt;
        let index = cap::_WindowsByHandle::file_index(meta).ok_or_else(|| io::Error::other("missing file identity"))?;
        (index, meta.creation_time()).hash(&mut hash);
    }
    Ok(format!(".pdfcraft-mail-{:016x}.owner", hash.finish()).into())
}

fn current_record(dir: &File, name: &Path) -> Option<PathBuf> {
    let meta = cap::stat(dir, name, cap::FollowSymlinks::No).ok()?;
    if !meta.is_file() {
        return None;
    }
    record(name, &meta).ok()
}

fn remove_recorded(dir: &File, name: &Path) -> bool {
    let Some(marker) = current_record(dir, name) else { return false };
    if !cap::stat(dir, &marker, cap::FollowSymlinks::No).is_ok_and(|m| m.is_file() && m.len() == 0) || cap::remove_file(dir, name).is_err() {
        return false;
    }
    let _ = cap::remove_file(dir, &marker);
    true
}

pub(super) fn remove_copy(path: &Path) {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let (Some(root), Some(leaf)) = (parent.parent(), parent.file_name())
        && let Ok(root) = root_handle(root)
        && let Ok(dir) = cap::open_dir_nofollow(&root, Path::new(leaf))
        && remove_recorded(&dir, Path::new(name))
    {
        let _ = cap::remove_open_dir(dir);
    }
}

pub(crate) fn prune(root: &File, age: Duration) {
    let Ok(entries) = cap::read_base_dir(root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else { continue };
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(dir) = cap::open_dir_nofollow(root, Path::new(&name)) else { continue };
        if !dir.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|elapsed| elapsed > age) {
            continue;
        }
        let Ok(files) = cap::read_base_dir(&dir) else { continue };
        let mut removed = false;
        for file in files.flatten() {
            let leaf = file.file_name();
            if Path::new(&leaf).extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf") || e.eq_ignore_ascii_case("eml")) {
                removed |= remove_recorded(&dir, Path::new(&leaf));
            }
        }
        if removed {
            // On Unix remove_open_dir searches the parent for the directory
            // once per removal. We already have its parent and exact name.
            #[cfg(unix)]
            {
                use cap::MetadataExt;
                if let Ok(held) = cap::Metadata::from_file(&dir)
                    && let Ok(named) = cap::stat(root, Path::new(&name), cap::FollowSymlinks::No)
                    && named.is_dir()
                    && (held.dev(), held.ino()) == (named.dev(), named.ino())
                {
                    let _ = cap::remove_dir(root, Path::new(&name));
                }
            }
            #[cfg(not(unix))]
            let _ = cap::remove_open_dir(dir);
        }
    }
}
