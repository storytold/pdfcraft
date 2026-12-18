//! Consume one Windows update failure (#5546), including the path to any files the helper couldn't restore.

use craft::ui::runtime::{env::WindowKey, toast};
use craft_update::Paths;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use winsafe::co;

const RECORD: &str = "self-update-error.txt";
const PENDING: &str = "self-update-error.pending";
const WINDOW: usize = 4096;

pub(super) fn pending(paths: &Paths) -> Option<(Claim, String)> {
    match claim(paths).and_then(|claim| message(&claim).map(|text| (claim, text))) {
        Ok(result) => Some(result),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::WouldBlock) => None,
        Err(e) => {
            log::warn!("couldn't read the last update failure: {}", e.kind());
            None
        }
    }
}

/// Dropping the claim without a displayed notice releases the lock and leaves the record for retry.
pub(super) struct Claim {
    path: PathBuf,
    _lock: File,
}

fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(io::Error::other("expected a regular update failure record")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The helper replaces RECORD independently. Keep a single pending record under a stable name,
/// so even a process exit before the first frame cannot lose the reason or consume a later update.
fn claim(paths: &Paths) -> io::Result<Claim> {
    let logs = paths.logs();
    let source = logs.join(RECORD);
    let path = logs.join(PENDING);
    if !regular(&path)? && !regular(&source)? {
        return Err(io::ErrorKind::NotFound.into());
    }
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw())
        .open(logs.join("self-update-error.lock"))?;
    lock.try_lock()?;
    // Recheck after acquiring the lock: another launch may already have shown the notice.
    if !regular(&path)? {
        if !regular(&source)? {
            return Err(io::ErrorKind::NotFound.into());
        }
        std::fs::rename(source, &path)?;
    }
    Ok(Claim { path, _lock: lock })
}

fn message(claim: &Claim) -> io::Result<String> {
    // The helper finishes writing before publication, but its write handle can still be open.
    let file = File::options().read(true).custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw()).open(&claim.path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular update failure record"));
    }
    read_message(file, meta.len())
}

impl Claim {
    pub(super) fn acknowledge_after_display(self, ctx: &egui::Context, title: String) {
        ctx.add_plugin(Receipt(Some((self, title))));
    }

    fn acknowledge(self) {
        if let Err(e) = std::fs::remove_file(&self.path) {
            log::warn!("couldn't clear the displayed update failure: {}", e.kind());
        }
    }
}

/// Only acknowledge a matching card carried over from a completed frame. Another pass of the
/// same frame can still be discarded, and a different viewport cannot present this notice.
struct Receipt(Option<(Claim, String)>);

impl egui::Plugin for Receipt {
    fn debug_name(&self) -> &'static str {
        "PdfCraft update failure"
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let Some((_, title)) = &self.0 else { return };
        let ctx = ui.ctx();
        if ctx.viewport_id() == egui::ViewportId::ROOT
            && ctx.current_pass_index() == 0
            && toast::cards(ctx, &WindowKey::main()).iter().any(|card| card.toast.title.as_ref().is_some_and(|t| t.as_str() == title))
            && let Some((claim, _)) = self.0.take()
        {
            claim.acknowledge();
        }
    }
}

/// A long record can end with the only copy of the recovery path. Read at most 4 KiB from
/// each end of the same file, then limit the notice by Unicode characters.
fn read_message(mut file: impl Read + Seek, len: u64) -> io::Result<String> {
    const KEEP: usize = 300;
    let oversized = len > WINDOW as u64;
    let mut bytes = vec![0; len.min(WINDOW as u64) as usize];
    file.read_exact(&mut bytes)?;
    let first = String::from_utf8_lossy(&bytes);
    let text = first.trim();
    if !oversized && text.chars().count() <= KEEP * 2 {
        return Ok(text.to_owned());
    }
    let head: String = text.chars().take(KEEP).collect();
    // A failed read can partially overwrite the buffer. Keep the original reason, never a partial path.
    if oversized && file.seek(SeekFrom::Start(len - WINDOW as u64)).and_then(|_| file.read_exact(&mut bytes)).is_err() {
        return Ok(format!("{head} …"));
    }
    let last = String::from_utf8_lossy(&bytes);
    let end = last.trim_end();
    let tail: String = end.chars().skip(end.chars().count().saturating_sub(KEEP)).collect();
    Ok(format!("{head} … {tail}"))
}

#[cfg(test)]
mod tests {
    use super::{WINDOW, claim, message, pending, read_message};
    use craft::platform::temp::TempDir;
    use craft_update::paths::write_atomic;

    #[test]
    fn a_short_tail_read_still_shows_the_installation_error() {
        let reason = "Could not replace pdfcraft.exe";
        let prefix = format!("{reason} {}", "é".repeat(WINDOW));
        // The record was shortened after its length was read. Only part of the last window remains.
        let len = prefix.len() + WINDOW;
        let shortened = format!("{prefix}incomplete recovery path");
        let shown = read_message(std::io::Cursor::new(shortened), len as u64).unwrap();
        assert!(shown.starts_with(reason) && shown.ends_with('…'), "{shown}");
        assert!(!shown.contains("incomplete recovery path"));
    }

    #[test]
    fn a_directory_at_the_record_path_is_left_intact() {
        let root = TempDir::new("pdfcraft-update").unwrap();
        let paths = craft_update::Paths::under(root.path());
        let directory = paths.logs().join("self-update-error.txt");
        std::fs::create_dir_all(&directory).unwrap();
        let unrelated = directory.join("keep.txt");
        std::fs::write(&unrelated, "keep").unwrap();

        assert!(pending(&paths).is_none());
        assert!(unrelated.is_file());
    }

    #[test]
    fn a_published_failure_is_readable_before_the_helper_closes_its_handle() {
        use std::io::Write as _;

        let root = TempDir::new("pdfcraft-update").unwrap();
        let paths = craft_update::Paths::under(root.path());
        std::fs::create_dir_all(paths.logs()).unwrap();
        let (staged, mut helper) = root.create("pending").unwrap();
        let reason = "Could not replace the previous version";
        helper.write_all(reason.as_bytes()).unwrap();
        std::fs::rename(staged, paths.logs().join("self-update-error.txt")).unwrap();

        let (claim, shown) = pending(&paths).unwrap();
        assert_eq!(shown, reason);
        claim.acknowledge();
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

        assert!(pending(&paths).is_none(), "another launch must not take a live claim");
        let shown = message(&claimed).unwrap();
        assert!(shown.starts_with("First update failed") && shown.ends_with("recover from folder A"), "{shown}");
        claimed.acknowledge();
        let (next, shown) = pending(&paths).unwrap();
        assert_eq!(shown, second);
        next.acknowledge();
        assert!(pending(&paths).is_none());
    }
}
