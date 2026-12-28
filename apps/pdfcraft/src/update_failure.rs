//! Show Windows update failures (#5546), including the path to any files the helper couldn't restore.

use craft_update::Paths;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use winsafe::co;

const RECORD: &str = "self-update-error.txt";
const PENDING: &str = "self-update-error.pending";
const PREFIX: &str = "self-update-error.pending-";
const WINDOW: usize = 4096;

pub(super) struct Claim {
    path: PathBuf,
    file: File,
    acknowledged: bool,
}

fn open_record(path: &Path) -> io::Result<File> {
    let file = File::options().read(true).custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw()).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular update failure record"));
    }
    Ok(file)
}

/// Use a separate name for each publication. Neither the frame's shared updater nor a later
/// helper publication can consume it. The directory lock covers only the short handoff.
fn stage(logs: &Path) -> io::Result<PathBuf> {
    let source = logs.join(RECORD);
    let file = open_record(&source)?;
    let info = winapi_util::file::information(&file)?;
    drop(file);
    let path = logs.join(format!("{PREFIX}{:016x}", info.file_index()));
    if path.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(source, &path)?;
    Ok(path)
}

fn claim(paths: &Paths) -> io::Result<Vec<(Claim, String)>> {
    let logs = paths.logs();
    let mut records = Vec::new();
    for entry in std::fs::read_dir(&logs)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == PENDING || name.strip_prefix(PREFIX).is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())) {
            records.push(entry.path());
            // Bound the number of open files from a user-writable directory. Always include
            // the current publication separately, even after many interrupted launches.
            if records.len() == 8 {
                break;
            }
        }
    }
    if records.is_empty() && logs.join(RECORD).symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Ok(Vec::new());
    }
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(co::FILE_FLAG::OPEN_REPARSE_POINT.raw())
        .open(logs.join("self-update-error.lock"))?;
    lock.lock()?;
    match stage(&logs) {
        Ok(path) => records.push(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => log::warn!("couldn't stage an update failure: {}", e.kind()),
    }
    drop(lock);
    let mut claims = Vec::new();
    for path in records {
        // Another window may own this record. It does not own any newer publication.
        let read = open_record(&path).and_then(|file| {
            file.try_lock()?;
            let text = read_message(&file, file.metadata()?.len())?;
            Ok((file, text))
        });
        match read {
            Ok((file, text)) => claims.push((Claim { path, file, acknowledged: false }, text)),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::NotFound) => (),
            Err(e) => log::warn!("couldn't read an update failure: {}", e.kind()),
        }
    }
    Ok(claims)
}

pub(super) fn pending(paths: &Paths) -> Vec<(Claim, String)> {
    match claim(paths) {
        Ok(claims) => claims,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            log::warn!("couldn't claim update failures: {}", e.kind());
            Vec::new()
        }
    }
}

impl Claim {
    fn acknowledge(mut self) -> io::Result<()> {
        let current = winapi_util::file::information(&open_record(&self.path)?)?;
        let original = winapi_util::file::information(&self.file)?;
        if current.volume_serial_number() == original.volume_serial_number() && current.file_index() == original.file_index() {
            std::fs::remove_file(&self.path)?;
        }
        self.acknowledged = true;
        Ok(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        // Restore an interrupted notice for older builds only if the helper hasn't published
        // another failure. Hard-link creation never overwrites a newer file. On a filesystem
        // without links, or after a crash, the pending name is itself the retry record.
        if !self.acknowledged && std::fs::hard_link(&self.path, self.path.with_file_name(RECORD)).is_ok() {
            let _ = std::fs::remove_file(&self.path);
        }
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
        egui::Shape::Text(text) => !text.galley.elided && text.galley.text() == title && clip.contains_rect(text.visual_bounding_rect()),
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
        let cards = craft::ui::runtime::toast::cards(ctx, &craft::ui::runtime::env::WindowKey::main());
        self.painted = self
            .notices
            .iter()
            .map(|(_, title)| {
                cards.iter().any(|card| card.toast.title.as_ref().is_some_and(|label| label.as_str() == title))
                    && output.shapes.iter().any(|s| paints(&s.shape, title, s.clip_rect.intersect(ctx.viewport_rect())))
            })
            .collect();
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

/// The bounded notice can start or end mid-path. Reconstruct diagnostics from known helper
/// phrases and numbers only, since even the first error can contain a private file name.
pub(super) fn support_summary(message: &str) -> String {
    const INSTALLER: &str = "the Windows Installer stopped with error ";
    let mut summary = if let Some(code) = message.strip_prefix(INSTALLER).and_then(|s| s.split(';').next()?.parse::<i32>().ok()) {
        format!("{INSTALLER}{code}")
    } else {
        let reason = [
            "couldn't replace",
            "couldn't create",
            "couldn't start",
            "couldn't schedule the update",
            "couldn't find this program",
            "the previous files of a failed update",
            "Access is denied",
            "disk full",
            "Could not install",
        ]
        .into_iter()
        .find(|reason| message.starts_with(reason))
        .or_else(|| message.contains("isn't signed").then_some("signature check failed"))
        .or_else(|| message.contains("was still running after a minute").then_some("application still running"))
        .unwrap_or("details available in the local notice");
        reason.to_owned()
    };
    if let Some((_, rest)) = message.split_once("(os error ")
        && let Some(code) = rest.split_once(')').and_then(|(n, _)| n.parse::<i32>().ok())
    {
        summary.push_str(&format!(" ({})", io::Error::from_raw_os_error(code)));
    }
    if message.contains("couldn't put back ") {
        summary.push_str("; couldn't put back previous files");
    }
    if let Some((_, path)) =
        message.split_once("The previous files are in ").or_else(|| message.split_once("the previous files of a failed update are in "))
    {
        let path = path.split(';').next().unwrap_or_default();
        let leaf = path.rsplit(['\\', '/']).next().unwrap_or_default();
        summary.push_str(". Recovery: [redacted]");
        if let Some(stamp) = leaf.strip_prefix("launcher-update-recovery-").and_then(|s| s.parse::<u128>().ok()) {
            summary.push_str(&format!(r"\launcher-update-recovery-{stamp}"));
        } else if path.ends_with(r"\launcher-update\backup") || path.ends_with("/launcher-update/backup") {
            summary.push_str(r"\launcher-update\backup");
        }
    }
    summary.chars().take(600).collect()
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
    use super::{WINDOW, claim, pending, read_message, support_summary};

    #[test]
    fn only_updater_generated_recovery_names_reach_the_log() {
        let backup =
            support_summary(r"the previous files of a failed update are in C:\private\launcher-update\backup; move them out of the way first");
        assert!(backup.ends_with(r"[redacted]\launcher-update\backup"));
        assert!(!backup.contains("private"));
        for path in [r"C:\PdfCraft\private-recovery-folder", "//private/launcher-update-recovery-private", "private\nforged"] {
            let summary = support_summary(&format!("disk full. The previous files are in {path}"));
            assert!(summary.contains("disk full") && summary.ends_with("[redacted]"));
            assert!(!summary.contains("private") && !summary.contains("forged"));
        }
    }
    use craft::platform::temp::TempDir;
    use craft_update::paths::write_atomic;

    #[test]
    fn a_clipped_recovery_line_is_not_delivery() {
        let ctx = egui::Context::default();
        let title = "Installation failed\nRecover from folder A";
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.painter().text(egui::pos2(20.0, 20.0), egui::Align2::LEFT_TOP, title, egui::FontId::default(), egui::Color32::WHITE);
        });
        output.textures_delta.clear();
        let shape = &output.shapes.iter().find(|s| super::paints(&s.shape, title, egui::Rect::EVERYTHING)).unwrap().shape;
        let mut clip = shape.visual_bounding_rect();
        clip.max.y = clip.center().y;
        assert!(!super::paints(shape, title, clip));
    }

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
        assert!(craft_update::self_update::take_failure(&paths).is_none(), "the first frame must not consume a claimed record");
        drop(ctx);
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
        assert!(pending(&paths).is_empty(), "another launch must not take a live claim");
        let second = "Second update failed, recover from folder B";
        write_atomic(&record, second.as_bytes()).unwrap();

        let (next, newer) = pending(&paths).pop().expect("a second window can claim the new failure immediately");
        assert_eq!(newer, second);
        drop(next);
        assert!(shown.starts_with("First update failed") && shown.ends_with("recover from folder A"), "{shown}");
        claimed.acknowledge().unwrap();
        let (next, shown) = pending(&paths).pop().unwrap();
        assert_eq!(shown, second);
        next.acknowledge().unwrap();
        assert!(pending(&paths).is_empty());
    }
}
