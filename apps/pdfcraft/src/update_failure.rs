//! Show Windows update failures (#5546), including the path to any files the helper couldn't restore.

use craft_update::Paths;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use winsafe::co;

const RECORD: &str = "self-update-error.txt";
const PENDING: &str = "self-update-error.pending";
const WINDOW: usize = 4096;

pub(super) struct Claim {
    path: PathBuf,
    record: FileId,
    _lock: std::sync::Arc<File>,
}

#[derive(PartialEq)]
struct FileId {
    volume: u64,
    index: u64,
    created: Option<u64>,
}

fn open_record(path: &Path) -> io::Result<(FileId, File)> {
    let file = File::options().read(true).custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw()).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular update failure record"));
    }
    let info = winapi_util::file::information(&file)?;
    Ok((FileId { volume: info.volume_serial_number(), index: info.file_index(), created: info.creation_time() }, file))
}

/// Keep the publication in place for older builds until the notice is painted. Also replay an
/// interrupted acknowledgement, without making a newer failure wait for another launch.
fn claim(paths: &Paths) -> io::Result<Vec<(Claim, String)>> {
    let logs = paths.logs();
    let records = [logs.join(PENDING), logs.join(RECORD)];
    if records.iter().all(|path| path.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)) {
        return Ok(Vec::new());
    }
    let lock = std::sync::Arc::new(
        File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw())
            .open(logs.join("self-update-error.lock"))?,
    );
    lock.try_lock()?;
    let mut claims = Vec::new();
    for path in records {
        // Keep the identity and bounded text, not an open file that blocks the Windows helper's rename.
        let read = open_record(&path).and_then(|(record, file)| {
            let len = file.metadata()?.len();
            Ok((record, read_message(file, len)?))
        });
        match read {
            Ok((record, text)) => claims.push((Claim { path, record, _lock: lock.clone() }, text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => log::warn!("couldn't read an update failure: {}", e.kind()),
        }
    }
    Ok(claims)
}

pub(super) fn pending(paths: &Paths) -> Vec<(Claim, String)> {
    match claim(paths) {
        Ok(claims) => claims,
        Err(e) => {
            if e.kind() != io::ErrorKind::WouldBlock {
                log::warn!("couldn't claim update failures: {}", e.kind());
            }
            Vec::new()
        }
    }
}

impl Claim {
    fn acknowledge(self) -> io::Result<()> {
        let staged = self.path.with_file_name(PENDING);
        if self.path != staged {
            // A replacement before this point belongs to the next launch. A replacement during
            // the rename is retained in the pending slot by the second identity check below.
            if staged.try_exists()? || open_record(&self.path)?.0 != self.record {
                return Ok(());
            }
            std::fs::rename(&self.path, &staged)?;
        }
        // NTFS can give a renamed file the creation time of a previous occupant of the
        // destination. Its volume and file index, however, survive the rename.
        let (current, file) = open_record(&staged)?;
        drop(file);
        if current.volume == self.record.volume && current.index == self.record.index {
            std::fs::remove_file(staged)?;
        }
        Ok(())
    }
}

pub(super) fn after_display(ctx: &egui::Context, notices: Vec<(Claim, String)>) {
    if !notices.is_empty() {
        ctx.add_plugin(Receipt { notices, painted: Vec::new() });
    }
}

struct Receipt {
    notices: Vec<(Claim, String)>,
    painted: Vec<bool>,
}

fn paints(shape: &egui::Shape, title: &str, clip: egui::Rect) -> bool {
    match shape {
        egui::Shape::Text(text) => text.galley.text() == title && text.visual_bounding_rect().intersects(clip),
        egui::Shape::Vec(shapes) => shapes.iter().any(|s| paints(s, title, clip)),
        _ => false,
    }
}

impl egui::Plugin for Receipt {
    fn debug_name(&self) -> &'static str {
        "PdfCraft update failure"
    }

    // Only the last pass supplies the frame's paint output. A sizing pass or a queued card alone
    // cannot acknowledge a notice. Wait for the next frame before touching the files.
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        if self.notices.is_empty() || ctx.viewport_id() != egui::ViewportId::ROOT {
            return;
        }
        self.painted = self.notices.iter().map(|(_, title)| output.shapes.iter().any(|s| paints(&s.shape, title, s.clip_rect))).collect();
        if self.painted.contains(&true) {
            ctx.request_repaint();
        }
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx();
        if self.painted.is_empty() || ctx.viewport_id() != egui::ViewportId::ROOT || ctx.current_pass_index() != 0 {
            return;
        }
        for ((claim, title), painted) in std::mem::take(&mut self.notices).into_iter().zip(self.painted.drain(..)) {
            if !painted {
                self.notices.push((claim, title));
            } else if let Err(e) = claim.acknowledge() {
                log::warn!("couldn't clear a displayed update failure: {}", e.kind());
            }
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
    use super::{WINDOW, claim, pending, read_message};
    use craft::platform::temp::TempDir;
    use craft_update::paths::write_atomic;

    #[test]
    fn a_queued_card_without_paint_does_not_acknowledge_the_record() {
        use craft::ui::runtime::{env::WindowKey, toast};

        let root = TempDir::new("pdfcraft-update").unwrap();
        let paths = craft_update::Paths::under(root.path());
        let record = paths.logs().join("self-update-error.txt");
        let reason = "could not install the update";
        write_atomic(&record, reason.as_bytes()).unwrap();
        let ctx = egui::Context::default();
        crate::tests::install_runtime(&ctx);
        super::after_display(&ctx, pending(&paths));
        let window = WindowKey::main();
        toast::post(&ctx, &window, toast::Toast::new("").title(reason));
        for _ in 0..2 {
            ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        }
        assert!(!toast::cards(&ctx, &window).is_empty());
        assert_eq!(std::fs::read_to_string(record).unwrap(), reason);
    }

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

        assert!(pending(&paths).is_empty());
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

        let (claim, shown) = pending(&paths).pop().unwrap();
        assert_eq!(shown, reason);
        claim.acknowledge().unwrap();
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
        let (claimed, shown) = claim(&paths).unwrap().pop().unwrap();
        let second = "Second update failed, recover from folder B";
        write_atomic(&record, second.as_bytes()).unwrap();

        assert!(pending(&paths).is_empty(), "another launch must not take a live claim");
        assert!(shown.starts_with("First update failed") && shown.ends_with("recover from folder A"), "{shown}");
        claimed.acknowledge().unwrap();
        let (next, shown) = pending(&paths).pop().unwrap();
        assert_eq!(shown, second);
        next.acknowledge().unwrap();
        assert!(pending(&paths).is_empty());
    }
}
