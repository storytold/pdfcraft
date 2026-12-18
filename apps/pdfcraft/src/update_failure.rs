//! Consume one Windows update failure (#5546), including the path to any files the helper couldn't restore.

use craft::platform::temp::TempDir;
use craft_update::Paths;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use winsafe::co;

const RECORD: &str = "self-update-error.txt";

pub(super) fn take(paths: &Paths) -> Option<String> {
    match claim(paths).and_then(message) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            log::warn!("couldn't read the last update failure: {e}");
            None
        }
    }
}

/// The helper publishes by replacing RECORD. Claim it with a rename on the same volume before
/// reading either end. Only this launch's private copy is removed when the directory drops.
fn claim(paths: &Paths) -> io::Result<TempDir> {
    let logs = paths.logs();
    let source = logs.join(RECORD);
    if !source.symlink_metadata()?.is_file() {
        return Err(io::Error::other("expected a regular update failure record"));
    }
    let dir = TempDir::new_in(&logs, "pdfcraft-failure")?;
    // Replace a file so a directory swapped in at the source cannot be moved into the cleanup tree.
    let (target, slot) = dir.create(RECORD)?;
    drop(slot);
    std::fs::rename(source, target)?;
    Ok(dir)
}

/// A long record can end with the only copy of the recovery path. Read at most 4 KiB from
/// each end of the same file, then limit the notice and log entry by Unicode characters.
fn message(dir: TempDir) -> io::Result<String> {
    const KEEP: usize = 300;
    const WINDOW: usize = 4096;
    // The helper finishes writing before publication, but its write handle can still be open.
    let mut file = File::options().read(true).custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw()).open(dir.path().join(RECORD))?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular update failure record"));
    }
    let oversized = meta.len() > WINDOW as u64;
    let mut bytes = vec![0; meta.len().min(WINDOW as u64) as usize];
    file.read_exact(&mut bytes)?;
    let first = String::from_utf8_lossy(&bytes);
    let text = first.trim();
    if !oversized && text.chars().count() <= KEEP * 2 {
        return Ok(text.to_owned());
    }
    let head: String = text.chars().take(KEEP).collect();
    if oversized {
        file.seek(SeekFrom::End(-(WINDOW as i64)))?;
        file.read_exact(&mut bytes)?;
    }
    let last = String::from_utf8_lossy(&bytes);
    let end = last.trim_end();
    let tail: String = end.chars().skip(end.chars().count().saturating_sub(KEEP)).collect();
    Ok(format!("{head} … {tail}"))
}

#[cfg(test)]
mod tests {
    use super::{claim, message, take};
    use craft::platform::temp::TempDir;
    use craft_update::paths::write_atomic;

    #[test]
    fn a_directory_at_the_record_path_is_left_intact() {
        let root = TempDir::new("pdfcraft-update").unwrap();
        let paths = craft_update::Paths::under(root.path());
        let directory = paths.logs().join("self-update-error.txt");
        std::fs::create_dir_all(&directory).unwrap();
        let unrelated = directory.join("keep.txt");
        std::fs::write(&unrelated, "keep").unwrap();

        assert!(take(&paths).is_none());
        assert!(unrelated.is_file());
    }

    #[test]
    fn a_published_failure_is_readable_before_the_helper_closes_its_handle() {
        use std::io::Write as _;

        let root = TempDir::new("pdfcraft-update").unwrap();
        let paths = craft_update::Paths::under(root.path());
        std::fs::create_dir_all(paths.logs()).unwrap();
        let (pending, mut helper) = root.create("pending").unwrap();
        let reason = "Could not replace the previous version";
        helper.write_all(reason.as_bytes()).unwrap();
        std::fs::rename(pending, paths.logs().join("self-update-error.txt")).unwrap();

        assert_eq!(take(&paths).as_deref(), Some(reason));
        drop(helper);
    }

    #[test]
    fn a_new_failure_published_during_startup_waits_for_the_next_launch() {
        let root = TempDir::new("pdfcraft-update").unwrap();
        let paths = craft_update::Paths::under(root.path());
        let record = paths.logs().join("self-update-error.txt");
        let first = format!("First update failed {} recover from folder A", "é".repeat(10_000));
        write_atomic(&record, first.as_bytes()).unwrap();

        // Publish the next record as the helper does, after startup has taken the first one.
        let claimed = claim(&paths).unwrap();
        let second = "Second update failed, recover from folder B";
        write_atomic(&record, second.as_bytes()).unwrap();

        let shown = message(claimed).unwrap();
        assert!(shown.starts_with("First update failed") && shown.ends_with("recover from folder A"), "{shown}");
        assert_eq!(take(&paths).as_deref(), Some(second));
        assert!(take(&paths).is_none());
    }
}
