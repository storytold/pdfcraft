//! The settings files of a window in use: a save never holds up the window for another process's save.

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use craft::settings::{DiskFiles, SettingsFiles};

/// The settings files on disk, for a store that saves while its window is in use: a save does not wait for another
/// process that holds the lock, which would stop the window for up to two seconds. It fails with `WouldBlock`, and
/// the store tries again; a lock still held after [`LOCK_PATIENCE`](Self::LOCK_PATIENCE) is taken for stuck, and the
/// save goes ahead without it, as craft-libs' own files do.
#[derive(Default)]
pub struct WindowFiles {
    /// Since when saves have found the lock held.
    held_since: Mutex<Option<Instant>>,
    /// The save that just asked for the lock has to try again later.
    refused: AtomicBool,
}

impl WindowFiles {
    const LOCK_PATIENCE: Duration = Duration::from_secs(2);

    /// Whether another process holds the lock `DiskFiles` takes for the settings file at `path`.
    fn held(path: &Path) -> bool {
        let Some(name) = path.file_name() else { return false };
        let lock = path.with_file_name(format!(".{}.lock", name.to_string_lossy()));
        std::fs::File::open(lock).is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
    }
}

impl SettingsFiles for WindowFiles {
    fn lock(&self, path: &Path) -> Option<Box<dyn Any + Send>> {
        let mut held_since = self.held_since.lock().unwrap_or_else(PoisonError::into_inner);
        if !Self::held(path) {
            *held_since = None;
            return DiskFiles.lock(path);
        }
        if held_since.get_or_insert_with(Instant::now).elapsed() < Self::LOCK_PATIENCE {
            self.refused.store(true, Ordering::Relaxed);
        } else {
            log::warn!("settings: the lock of {} stays held, saving without it", path.display());
            *held_since = None;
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
        DiskFiles.write(path, text)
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
