//! The copy of a document an email program is handed as an attachment, and the names made for it
//! (shared by File ▸ Attach to email… and the `doc_email` tool).

use std::path::{Path, PathBuf};

/// Writes a copy with unsaved edits for the email app: into a new folder of its own under the
/// system's temp folder ([`new_copy_dir`]), created fresh as well, so nothing already at the name
/// (a file or a link someone else put there) is opened or written through, and only its owner can
/// read it (mode 0600 on Unix; on Windows the folder's owner-only access list, set before the file
/// exists, which the file inherits). Each send gets its own folder, so a later send of the same document never
/// replaces a copy the email app may not have read yet. Copies from earlier sends are removed once
/// they are a day old ([`crate::mail::LEFT_FOR`]): the email app took the file into its message
/// when it opened, and Windows clears no temp folder by itself.
pub fn write_private_copy(name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    write_private_copy_in(&std::env::temp_dir(), name, bytes)
}

/// Stage the open document inside a caller-validated writable directory. Confined automation
/// uses its allowed write root; each copy still gets an exclusively created private folder.
pub fn write_private_copy_in(parent: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    crate::mail::prune(parent, COPY_PREFIX, crate::mail::LEFT_FOR);
    let dir = new_copy_dir(parent)?;
    let target = dir.join(attachment_name(name));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = match opts.open(&target) {
        Ok(file) => file,
        Err(e) => {
            let _ = std::fs::remove_dir(&dir);
            return Err(e);
        }
    };
    if let Err(e) = file.write_all(bytes) {
        // Nothing half-written is left for the email app. The file is closed first (Windows can't
        // remove an open file), and only what was created here is removed.
        drop(file);
        let _ = std::fs::remove_file(&target);
        let _ = std::fs::remove_dir(&dir);
        return Err(e);
    }
    Ok(target)
}

/// Remove a copy made by [`write_private_copy`] that was never handed to an email app: the file,
/// then its folder (which only goes if empty). Anything else is left.
pub fn remove_copy(copy: Option<&Path>) {
    let Some(copy) = copy else { return };
    let _ = std::fs::remove_file(copy);
    if let Some(dir) = copy.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

/// The start of every copy folder's name ([`new_copy_dir`]).
const COPY_PREFIX: &str = "pdfcraft-send-email-";

/// How many names [`new_copy_dir`] tries before it gives up.
const COPY_DIR_ATTEMPTS: u32 = 16;

/// A folder made new under `parent` (never one already there: anything at the name, a folder or a
/// link, makes it try another), made for the current user alone before anything is put in it
/// ([`crate::mail::create_private_dir`]: mode 0700 on Unix, an owner-only access list on Windows,
/// which the copy inherits; the send fails where that can't be set up). The name is PdfCraft's, the
/// process's, the time's and a count's, so two sends never share one.
fn new_copy_dir(parent: &Path) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut taken = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
    for _ in 0..COPY_DIR_ATTEMPTS {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let count = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!("{COPY_PREFIX}{}-{nanos:x}-{count}", std::process::id()));
        match crate::mail::create_private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => taken = e,
            Err(e) => return Err(e),
        }
    }
    Err(taken)
}

/// Whether the file at `path` holds exactly `bytes` (the size first, then the contents in
/// pieces, so a file that differs is not read whole).
pub fn file_holds(path: &Path, bytes: &[u8]) -> bool {
    use std::io::Read;
    // A FIFO can replace a regular file before open. Never wait for its writer.
    #[cfg(unix)]
    let Ok(mut file) =
        rustix::fs::open(path, rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK, rustix::fs::Mode::empty()).map(std::fs::File::from)
    else {
        return false;
    };
    #[cfg(not(unix))]
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64) {
        return false;
    }
    let mut buf = vec![0u8; 64 * 1024];
    for expected in bytes.chunks(buf.len()) {
        let Some(got) = buf.get_mut(..expected.len()) else { return false };
        if file.read_exact(got).is_err() || got != expected {
            return false;
        }
    }
    // Nothing more in it: a file that grew since the size was read is not the same one.
    file.read(&mut buf[..1]).is_ok_and(|n| n == 0)
}

/// The attachment's file name: the document's, ending in .pdf, with nothing a path would read.
pub fn attachment_name(name: &str) -> String {
    let base: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '\0' | '?' | '*' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .collect();
    let base = base.trim().trim_start_matches('.').trim_end_matches(['.', ' ']);
    let base = if base.trim().is_empty() { "Document" } else { base };
    let stem = base.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_uppercase();
    let device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| {
            upper.strip_prefix(prefix).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
        });
    let safe = if device { format!("_{base}") } else { base.to_string() };
    if safe.to_ascii_lowercase().ends_with(".pdf") { safe } else { format!("{safe}.pdf") }
}

/// The message's subject: the document's name without its extension.
pub fn subject_for(name: &str) -> String {
    let n = name.trim();
    let stem =
        n.len().checked_sub(4).filter(|&i| n.get(i..).is_some_and(|ext| ext.eq_ignore_ascii_case(".pdf"))).and_then(|i| n.get(..i)).unwrap_or(n);
    let stem = stem.trim();
    if stem.is_empty() { "Document".to_string() } else { stem.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_holds_the_open_version_only_when_every_byte_matches() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("fixture");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.pdf");
        let long: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &long).unwrap();
        assert!(file_holds(&file, &long));
        assert!(!file_holds(&file, b""));
        let mut changed_last = long.clone();
        *changed_last.last_mut().unwrap() ^= 1;
        assert!(!file_holds(&file, &changed_last), "a difference past the first piece");
        assert!(!file_holds(&file, &long[..long.len() - 1]) && !file_holds(&file, &[long.as_slice(), b"x"].concat()), "another size");
        assert!(!file_holds(&dir.join("missing.pdf"), &long) && !file_holds(&dir, &long));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A copy from an earlier send is removed once it is a day old, at the next send; a newer one
    /// stays (the email app may not have opened its message yet).
    #[test]
    #[cfg(unix)]
    fn copies_from_earlier_sends_go_once_a_day_old() {
        let temp = tempfile::tempdir().unwrap();
        let day = crate::mail::LEFT_FOR + std::time::Duration::from_secs(60);
        let old = write_private_copy_in(temp.path(), "old.pdf", b"old").unwrap();
        let recent = write_private_copy_in(temp.path(), "recent.pdf", b"recent").unwrap();
        let dir = old.parent().unwrap().to_path_buf();
        std::fs::File::open(&dir).unwrap().set_modified(std::time::SystemTime::now() - day).unwrap();
        let new = write_private_copy_in(temp.path(), "new.pdf", b"new").unwrap();
        assert!(!dir.exists(), "the day-old copy is gone");
        assert!(recent.exists() && new.exists());
        remove_copy(Some(&recent));
        remove_copy(Some(&new));
    }

    #[test]
    fn names_and_subjects() {
        assert_eq!(attachment_name("CON.pdf"), "_CON.pdf");
        assert_eq!(attachment_name("lpt¹.pdf"), "_lpt¹.pdf");
        assert_eq!(attachment_name("Invoice 26340.pdf"), "Invoice 26340.pdf");
        assert_eq!(attachment_name("Invoice 26340"), "Invoice 26340.pdf");
        assert_eq!(attachment_name("a/b:c.PDF"), "a_b_c.PDF");
        assert_eq!(attachment_name("Q3: what? <draft> | \"final\"*.pdf"), "Q3_ what_ _draft_ _ _final__.pdf", "Windows' reserved characters");
        assert_eq!(attachment_name("   "), "Document.pdf");
        assert_eq!(attachment_name("..pdf"), "pdf.pdf");
        assert_eq!(subject_for("Invoice 26340.pdf"), "Invoice 26340");
        assert_eq!(subject_for("letter.PDF"), "letter");
        assert_eq!(subject_for(".pdf"), "Document");
        assert_eq!(subject_for("Año"), "Año");
        assert_eq!(subject_for("ñ.pdf"), "ñ");
    }
}
