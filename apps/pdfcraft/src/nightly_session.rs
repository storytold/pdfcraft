//! App-private Nightly session health, not telemetry or a Launcher protocol.
//! A live owner holds a separate persistent lease; secondary launches never rewrite its record.
//! Dropping the guard does not clear the marker. Only the app's controlled return path does.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

const RECORD: &str = "nightly-session.json";
const LEASE: &str = "nightly-session.lock";
const MAX_METADATA_BYTES: usize = 256;

pub struct Session {
    _lease: File,
    path: PathBuf,
    own_record: Vec<u8>,
    previous_unclean: bool,
}

fn regular_or_missing(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() && !metadata.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(io::Error::other("Nightly session state must be a regular file, not an alias or directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The owner's session, shared by the app's exit hook (macOS) and the code after the event loop.
pub type Shared = Arc<Mutex<Option<Session>>>;

/// The controlled return ([`Session::finish`]) by whichever path comes first; later calls do nothing.
pub fn finish_once(shared: &Shared, unclean_notice_shown: bool) {
    let watch = shared.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(watch) = watch
        && let Err(error) = watch.finish(unclean_notice_shown)
    {
        log::warn!("Nightly session state was left intact: {error}");
    }
}

fn write_atomic_no_follow(path: &Path, bytes: &[u8]) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(io::Error::other("Nightly session state must be a regular file, not an alias or directory"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    for attempt in 0..32_u32 {
        let temporary = dir.join(format!(".{}.{}-{attempt}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written {
            if let Err(cleanup) = std::fs::remove_file(&temporary) {
                log::warn!("could not remove {}: {cleanup}", temporary.display());
            }
            return Err(error);
        }
        return match std::fs::rename(&temporary, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Err(cleanup) = std::fs::remove_file(&temporary) {
                    log::warn!("could not remove {}: {cleanup}", temporary.display());
                }
                Err(error)
            }
        };
    }
    Err(io::Error::other("no free temporary name for the Nightly session state"))
}

impl Session {
    pub fn begin_with_health(root: Option<&Path>, version: &str, commit: Option<&str>) -> io::Result<(Option<Self>, bool)> {
        let watch = Self::begin(root, version, commit)?;
        let unavailable = root.is_some() && watch.is_none();
        Ok((watch, unavailable))
    }

    pub fn begin(root: Option<&Path>, version: &str, commit: Option<&str>) -> io::Result<Option<Self>> {
        let Some(root) = root else { return Ok(None) };
        if version.len() > MAX_METADATA_BYTES || commit.is_some_and(|c| c.len() > MAX_METADATA_BYTES) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Nightly session provenance exceeds its metadata bound"));
        }
        let lease_path = root.join(LEASE);
        let _ = regular_or_missing(&lease_path)?;
        let lease = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lease_path)?;
        match lease.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
        let path = root.join(RECORD);
        let previous_unclean = regular_or_missing(&path)?;
        let own_record = serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "channel": "nightly-v1",
            "version": version,
            "commit": commit,
        }))
        .map_err(io::Error::other)?;
        write_atomic_no_follow(&path, &own_record)?;
        Ok(Some(Self { _lease: lease, path, own_record, previous_unclean }))
    }

    pub fn previous_unclean(&self) -> bool {
        self.previous_unclean
    }

    pub fn finish(self, unclean_notice_shown: bool) -> io::Result<()> {
        if self.previous_unclean && !unclean_notice_shown {
            return Ok(());
        }
        self.complete()
    }

    pub fn complete(self) -> io::Result<()> {
        if !regular_or_missing(&self.path)? {
            return Ok(());
        }
        let mut current = Vec::new();
        File::open(&self.path)?.take((self.own_record.len() as u64).saturating_add(1)).read_to_end(&mut current)?;
        if current != self.own_record {
            return Err(io::Error::other("Nightly session record was replaced by another writer"));
        }
        std::fs::remove_file(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::{LEASE, MAX_METADATA_BYTES, RECORD, Session, Shared, finish_once};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pdfcraft-nightly-session-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn clean_exit_clears_record_and_unclean_drop_leaves_it() {
        let fixture = Fixture::new();
        let first = Session::begin(Some(&fixture.0), "first", Some("abc")).unwrap().unwrap();
        assert!(!first.previous_unclean());
        assert!(Session::begin(Some(&fixture.0), "busy", None).unwrap().is_none());
        first.complete().unwrap();
        assert!(!fixture.0.join(RECORD).exists());
        let dropped = Session::begin(Some(&fixture.0), "dropped", None).unwrap().unwrap();
        drop(dropped);
        let next = Session::begin(Some(&fixture.0), "next", None).unwrap().unwrap();
        assert!(next.previous_unclean());
        next.finish(false).unwrap();
        assert!(fixture.0.join(RECORD).exists());
        let final_run = Session::begin(Some(&fixture.0), "final", None).unwrap().unwrap();
        assert!(final_run.previous_unclean());
        final_run.finish(true).unwrap();
        assert!(!fixture.0.join(RECORD).exists());
    }

    #[test]
    fn finish_once_runs_only_once() {
        let fixture = Fixture::new();
        let shared: Shared = Arc::new(Mutex::new(Session::begin(Some(&fixture.0), "quitting", None).unwrap()));
        finish_once(&shared, false);
        assert!(!fixture.0.join(RECORD).exists());
        let successor = Session::begin(Some(&fixture.0), "successor", None).unwrap().unwrap();
        let record = std::fs::read(fixture.0.join(RECORD)).unwrap();
        finish_once(&shared, false);
        assert_eq!(std::fs::read(fixture.0.join(RECORD)).unwrap(), record);
        successor.complete().unwrap();
    }

    #[test]
    fn provenance_is_bounded() {
        let fixture = Fixture::new();
        assert!(Session::begin(Some(&fixture.0), &"x".repeat(MAX_METADATA_BYTES + 1), None).is_err());
        assert!(Session::begin(None, "", None).unwrap().is_none());
        assert_eq!(LEASE, "nightly-session.lock");
    }

    #[test]
    fn begin_with_health_reports_busy_and_complete_refuses_replaced_record() {
        let fixture = Fixture::new();
        let (owner, unavailable) = Session::begin_with_health(Some(&fixture.0), "owner", Some("123")).unwrap();
        assert!(!unavailable);
        let owner = owner.unwrap();
        let (secondary, sec_unavailable) = Session::begin_with_health(Some(&fixture.0), "secondary", None).unwrap();
        assert!(secondary.is_none());
        assert!(sec_unavailable);
        std::fs::write(fixture.0.join(RECORD), b"foreign writer").unwrap();
        assert!(owner.complete().is_err());
        assert_eq!(std::fs::read(fixture.0.join(RECORD)).unwrap(), b"foreign writer");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_record_or_lease_is_refused() {
        let fixture = Fixture::new();
        let target = fixture.0.join("outside.txt");
        std::fs::write(&target, b"keep").unwrap();
        for name in [LEASE, RECORD] {
            let link = fixture.0.join(name);
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(Session::begin(Some(&fixture.0), "nightly", None).is_err());
            assert_eq!(std::fs::read(&target).unwrap(), b"keep");
            std::fs::remove_file(&link).unwrap();
        }
    }
}
