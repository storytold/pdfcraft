//! The settings files of a window in use: a save never holds up the window for another process's save.

use std::any::Any;
use std::cell::Cell;
use std::fs::TryLockError;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use craft::settings::{DiskFiles, DocumentMut, SettingsFiles};

use crate::settings::{Layout, Recent, Session};

thread_local! {
    /// Whether this thread saves for the last time, in [`last_save`].
    static LAST_SAVE: Cell<bool> = const { Cell::new(false) };
}

/// Runs `save`, whose [`WindowFiles`] wait for another process's save, and after two seconds go ahead without the lock,
/// as `DiskFiles` do: for the save as the app ends, which can't be tried again.
pub(crate) fn last_save<R>(save: impl FnOnce() -> R) -> R {
    LAST_SAVE.set(true);
    let result = save();
    LAST_SAVE.set(false);
    result
}

/// The settings files on disk, for a store that saves while its window is in use: a save does not wait for another
/// process that holds the lock, which would stop the window for up to two seconds, and never goes ahead without it.
/// It fails with `WouldBlock`, and the store tries again. The system frees the lock when its process ends.
#[derive(Default)]
pub struct WindowFiles {
    /// The save that just asked for the lock has to try again later.
    refused: AtomicBool,
}

impl SettingsFiles for WindowFiles {
    /// The lock file of `DiskFiles`, taken the same way but without its wait: both keep each other out.
    fn lock(&self, path: &Path) -> Option<Box<dyn Any + Send>> {
        if LAST_SAVE.get() {
            return DiskFiles.lock(path);
        }
        let name = path.file_name()?.to_string_lossy();
        let lock = path.with_file_name(format!(".{name}.lock"));
        let taken = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .map_err(TryLockError::Error)
            .and_then(|file| file.try_lock().map(|()| file));
        match taken {
            Ok(file) => return Some(Box::new(file)),
            Err(TryLockError::WouldBlock) => self.refused.store(true, Ordering::Relaxed),
            Err(TryLockError::Error(e)) => log::warn!("settings: cannot open {}, saving without it: {e}", lock.display()),
        }
        None
    }

    /// The store reads the file right after it asked for the lock, before it writes anything.
    fn read_bytes(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        if self.refused.swap(false, Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "another window is saving its settings"));
        }
        DiskFiles.read_bytes(path)
    }

    fn write(&self, path: &Path, text: &str) -> io::Result<()> {
        DiskFiles.write(path, without_unwanted_files(text).as_deref().unwrap_or(text))
    }

    fn move_aside(&self, path: &Path) -> io::Result<PathBuf> {
        DiskFiles.move_aside(path)
    }

    fn write_backup(&self, path: &Path, text: &str) -> io::Result<()> {
        DiskFiles.write_backup(path, text)
    }

    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        DiskFiles.create_dir(dir)
    }

    fn check_writable(&self, dir: &Path) -> io::Result<()> {
        DiskFiles.check_writable(dir)
    }
}

/// `text` without the names of files its own preferences say not to keep; `None` when it holds none. A save merges two
/// windows value by value, so one window's "don't reopen" or shorter recent list can meet the other's list of files.
fn without_unwanted_files(text: &str) -> Option<String> {
    let mut doc: DocumentMut = text.parse().ok()?;
    let mut changed = false;
    if doc.get(Layout::KEY).and_then(|t| t.get("reopen_last_session")).and_then(|v| v.as_bool()) == Some(false)
        && let Some(session) = doc.get_mut(Session::KEY).and_then(|t| t.as_table_like_mut())
    {
        changed |= session.remove("last_session").is_some();
    }
    if let Some(recent) = doc.get_mut(Recent::KEY).and_then(|t| t.as_table_like_mut())
        && let Some(limit) = recent.get("recent_limit").and_then(|v| v.as_integer()).and_then(|n| usize::try_from(n).ok())
        && let Some(Ok(mut files)) = recent.get("recent").and_then(|v| v.as_str()).map(serde_json::from_str::<Vec<serde_json::Value>>)
        && files.len() > limit
    {
        files.truncate(limit);
        recent.insert("recent", serde_json::Value::from(files).to_string().into());
        changed = true;
    }
    changed.then(|| doc.to_string())
}
