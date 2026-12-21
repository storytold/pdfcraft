//! Mark-of-the-Web (#3990): the `Zone.Identifier` stream Windows keeps beside a file that came
//! from the internet. SmartScreen, Office's Protected View and archive tools read it to decide how
//! far to trust the file. A file saved out of a document (an attachment) gets the zone of the
//! document it came from, so a PDF from an email doesn't turn the files inside it into trusted
//! local ones.

use std::path::Path;

/// What Windows writes for a file from the internet (`URLZONE_INTERNET`). A file saved out of a
/// document that carries no zone gets this one: where the document came from is unknown.
pub const INTERNET_ZONE: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// A zone stream is a few short lines; a larger one isn't copied.
#[cfg(windows)]
const MAX_ZONE_STREAM: u64 = 64 * 1024;

/// Give `target` the zone of `source`: its `Zone.Identifier` stream, copied as it is, or the
/// Internet zone when `source` is `None` or has no zone. Windows only; elsewhere nothing is
/// written. Fails where the volume keeps no alternate data streams (FAT32, exFAT, some network
/// shares), so callers treat the mark as best effort. Fails with `NotFound` when `target` isn't an
/// existing file: writing `target:Zone.Identifier` would otherwise create an empty `target`. The
/// target is held open, without delete sharing, until the stream is written.
pub fn mark_from(target: &Path, source: Option<&Path>) -> std::io::Result<()> {
    match zone_from(source) {
        Some(zone) => mark_with(target, &zone),
        None => Ok(()),
    }
}

/// The zone [`mark_from`] gives a file taken out of the document at `source`: `source`'s
/// `Zone.Identifier` stream, or the Internet zone when `source` is `None` or has no zone. Kept for
/// a document that has no file of its own to read it from later (#7888): a PDF attachment opened
/// in a tab. `None` off Windows, where no zone is written.
pub fn zone_from(source: Option<&Path>) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        Some(source.and_then(read_zone).unwrap_or_else(|| INTERNET_ZONE.as_bytes().to_vec()))
    }
    #[cfg(not(windows))]
    {
        let _ = source;
        None
    }
}

/// Give `target` the zone `zone`, as [`zone_from`] or [`zone_of`] returned it, with
/// [`mark_from`]'s guarantees: Windows only, best effort, and `NotFound` rather than creating a
/// missing `target`.
pub fn mark_with(target: &Path, zone: &[u8]) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE: while this handle is open
        // the target can't be deleted or renamed, so the stream write below can't recreate it.
        const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        let held = std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(target)?;
        if !held.metadata()?.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "the zone's target is not a file"));
        }
        let written = std::fs::write(zone_stream(target), zone);
        drop(held);
        written
    }
    #[cfg(not(windows))]
    {
        let _ = (target, zone);
        Ok(())
    }
}

/// The zone of a document's own file at `path`, read when the document opens (#7887), so that the
/// copies it writes later (Save As, Sign as…) carry it even after the file was moved, deleted or
/// saved in place meanwhile. `Ok(Some(_))` when the file has a zone; `Ok(None)` when it has none,
/// a local file whose copies stay local (unlike [`zone_from`], no zone is made up); and an error
/// when a `Zone.Identifier` stream exists but can't be read, so the caller doesn't take the file
/// for a local one ([`mark_unread`]). Give a copy the zone with [`mark_with`]. `Ok(None)` off
/// Windows.
pub fn zone_of(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    #[cfg(windows)]
    {
        source_zone(path).map_err(|e| std::io::Error::new(e.kind(), format!("the original's Zone.Identifier stream could not be read: {e}")))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(None)
    }
}

/// Give `copy`, written from a document whose file had a zone that couldn't be read when it opened
/// ([`zone_of`] failed), a zone all the same: the file's own, read again from `file` (the
/// document's file) now, in case what held it has let go, or else [`INTERNET_ZONE`], the zone a
/// file of unknown origin gets (#3990), so the copy is never taken for a local file. `Ok(true)`
/// when the copy has the file's own zone, `Ok(false)` when it has the Internet zone instead (the
/// caller says so: the file's zone may have said more, such as where it came from). Fails as
/// [`mark_with`] does. Nothing is written off Windows.
pub fn mark_unread(copy: &Path, file: Option<&Path>) -> std::io::Result<bool> {
    match file.map(zone_of) {
        Some(Ok(Some(zone))) => mark_with(copy, &zone).map(|()| true),
        _ => mark_with(copy, INTERNET_ZONE.as_bytes()).map(|()| false),
    }
}

/// `path`'s `Zone.Identifier` stream, when it has one that reads as a zone. A stream that can't be
/// read counts as none here; [`zone_of`] tells the two apart.
#[cfg(windows)]
pub fn read_zone(path: &Path) -> Option<Vec<u8>> {
    source_zone(path).ok().flatten()
}

/// `path`'s zone: `Ok(None)` when it has none (no `Zone.Identifier` stream, one that isn't a zone,
/// or a volume that keeps no streams), and an error when an existing stream can't be read.
#[cfg(windows)]
fn source_zone(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let file = match std::fs::File::open(zone_stream(path)) {
        Ok(file) => file,
        Err(e) if no_zone_stream(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut zone = Vec::new();
    file.take(MAX_ZONE_STREAM.saturating_add(1)).read_to_end(&mut zone)?;
    let fits = u64::try_from(zone.len()).is_ok_and(|n| n <= MAX_ZONE_STREAM);
    Ok((fits && has_zone_id(&zone)).then_some(zone))
}

/// Whether opening a `Zone.Identifier` stream failed because there is no stream to read: the
/// stream (or the file) doesn't exist, or the volume keeps no alternate data streams, where
/// `name:stream` is an invalid name or unsupported (FAT32, exFAT, some network shares). Any other
/// failure (access denied, a sharing violation, a device error) leaves a zone that may exist
/// unread.
#[cfg(windows)]
fn no_zone_stream(e: &std::io::Error) -> bool {
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_INVALID_NAME: i32 = 123;
    e.kind() == std::io::ErrorKind::NotFound || matches!(e.raw_os_error(), Some(ERROR_NOT_SUPPORTED | ERROR_INVALID_NAME))
}

/// Whether `stream` has a `ZoneId=<number>` entry inside its `[ZoneTransfer]` section. Text that
/// only mentions those words elsewhere (say a `HostUrl` ending in `?ZoneId=3`) is not a zone.
#[cfg(windows)]
fn has_zone_id(stream: &[u8]) -> bool {
    let mut in_section = false;
    for line in stream.split(|&b| b == b'\n').map(<[u8]>::trim_ascii) {
        if line.starts_with(b"[") {
            in_section = line.eq_ignore_ascii_case(b"[ZoneTransfer]");
            continue;
        }
        let Some(eq) = line.iter().position(|&b| b == b'=') else { continue };
        let (key, value) = line.split_at(eq);
        let value = value.get(1..).unwrap_or_default().trim_ascii();
        if in_section && key.trim_ascii().eq_ignore_ascii_case(b"ZoneId") && (1..=10).contains(&value.len()) && value.iter().all(u8::is_ascii_digit) {
            return true;
        }
    }
    false
}

/// The path of `path`'s `Zone.Identifier` alternate data stream.
#[cfg(windows)]
fn zone_stream(path: &Path) -> std::path::PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    stream.into()
}

#[cfg(test)]
#[cfg(windows)]
mod tests {
    use super::*;

    /// A fresh folder in the temp directory, removed on drop.
    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!("pdfcraft-zone-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Dir(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_from_a_document_without_a_zone_gets_the_internet_zone() {
        let dir = Dir::new("none");
        let target = dir.0.join("invoice.exe");
        std::fs::write(&target, b"MZ").unwrap();
        mark_from(&target, None).unwrap();
        assert_eq!(read_zone(&target).unwrap(), INTERNET_ZONE.as_bytes());
        let source = dir.0.join("local.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        mark_from(&target, Some(&source)).unwrap();
        assert_eq!(read_zone(&target).unwrap(), INTERNET_ZONE.as_bytes());
        assert_eq!(std::fs::read(&target).unwrap(), b"MZ", "the file's own bytes are untouched");
    }

    #[test]
    fn a_missing_target_is_not_created() {
        let dir = Dir::new("missing");
        let target = dir.0.join("never saved.bin");
        assert_eq!(mark_from(&target, None).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert!(!target.exists(), "marking a file that was never written must not create it");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
        let folder = dir.0.join("folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(mark_from(&folder, None).is_err(), "a folder is not given a zone");
        assert!(read_zone(&folder).is_none());
    }

    /// A Save As whose copy never reached the disk is not created by copying the zone onto it.
    #[test]
    fn a_copy_to_a_missing_target_is_not_created() {
        let dir = Dir::new("copy-missing");
        let source = dir.0.join("from mail.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        std::fs::write(zone_stream(&source), INTERNET_ZONE).unwrap();
        let target = dir.0.join("never saved.pdf");
        let zone = zone_of(&source).unwrap().expect("the source has a zone");
        assert_eq!(mark_with(&target, &zone).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert!(!target.exists(), "copying a zone onto a file that was never written must not create it");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "only the source is in the folder");
    }

    #[test]
    fn a_file_from_a_document_gets_that_documents_zone() {
        let dir = Dir::new("copy");
        let source = dir.0.join("from mail.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://mail.example/\r\nHostUrl=https://mail.example/a.pdf\r\n";
        std::fs::write(zone_stream(&source), zone).unwrap();
        let target = dir.0.join("macro.docm");
        std::fs::write(&target, b"PK").unwrap();
        mark_from(&target, Some(&source)).unwrap();
        assert_eq!(read_zone(&target).unwrap(), zone.as_bytes());
    }

    /// A Save As copy takes the zone of a document from the internet (#7887), and a copy of a
    /// local document stays as it was: unlike [`mark_from`], no Internet zone is made up.
    #[test]
    fn a_copy_takes_only_a_zone_the_source_has() {
        let dir = Dir::new("save-as");
        let source = dir.0.join("from mail.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://mail.example/a.pdf\r\n";
        std::fs::write(zone_stream(&source), zone).unwrap();
        // Read when the document opens: the copy gets it even once the original is gone.
        let opened = zone_of(&source).unwrap();
        std::fs::remove_file(&source).unwrap();
        let copy = dir.0.join("copy.pdf");
        std::fs::write(&copy, b"%PDF").unwrap();
        mark_with(&copy, opened.as_deref().expect("the source has a zone")).unwrap();
        assert_eq!(read_zone(&copy).unwrap(), zone.as_bytes());
        let local = dir.0.join("local.pdf");
        std::fs::write(&local, b"%PDF").unwrap();
        assert_eq!(zone_of(&local).unwrap(), None, "a local file has no zone, and none is made up");
    }

    /// A source whose zone stream exists but can't be read (here another handle holds it without
    /// sharing) is not taken for a local file: reading it fails, so the save can warn, rather than
    /// reading as no zone.
    #[test]
    fn a_source_zone_that_cant_be_read_is_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = Dir::new("unreadable");
        let source = dir.0.join("from mail.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        std::fs::write(zone_stream(&source), INTERNET_ZONE).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(zone_stream(&source)).unwrap();
        let err = zone_of(&source).unwrap_err();
        assert!(!no_zone_stream(&err), "a stream that exists is not reported as missing: {err}");
        assert!(err.to_string().contains("could not be read"), "{err}");
        drop(held);
        assert_eq!(zone_of(&source).unwrap().as_deref(), Some(INTERNET_ZONE.as_bytes()), "once readable, the zone is read");
    }

    /// A copy of a document whose zone couldn't be read at open gets the file's zone when it reads
    /// now, and the Internet zone when it still doesn't (or there is no file): never no zone.
    #[test]
    fn a_copy_of_a_document_with_an_unread_zone_is_never_left_local() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = Dir::new("unread-copy");
        let source = dir.0.join("from mail.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        let zone = "[ZoneTransfer]\r\nZoneId=4\r\nHostUrl=https://example.test/x.pdf\r\n";
        std::fs::write(zone_stream(&source), zone).unwrap();
        let copy = dir.0.join("copy.pdf");
        std::fs::write(&copy, b"%PDF").unwrap();
        assert!(mark_unread(&copy, Some(&source)).unwrap(), "a zone that reads now is the file's own");
        assert_eq!(read_zone(&copy).as_deref(), Some(zone.as_bytes()));
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(zone_stream(&source)).unwrap();
        assert!(!mark_unread(&copy, Some(&source)).unwrap(), "a zone still unread is not the file's own");
        drop(held);
        assert_eq!(read_zone(&copy).as_deref(), Some(INTERNET_ZONE.as_bytes()), "the copy is marked as from the internet");
        std::fs::write(zone_stream(&copy), b"").unwrap();
        assert!(!mark_unread(&copy, None).unwrap());
        assert_eq!(read_zone(&copy).as_deref(), Some(INTERNET_ZONE.as_bytes()));
    }

    #[test]
    fn a_stream_that_isnt_a_zone_is_not_copied() {
        let dir = Dir::new("junk");
        let source = dir.0.join("odd.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        std::fs::write(zone_stream(&source), b"not a zone").unwrap();
        let target = dir.0.join("notes.txt");
        std::fs::write(&target, b"hello").unwrap();
        mark_from(&target, Some(&source)).unwrap();
        assert_eq!(read_zone(&target).unwrap(), INTERNET_ZONE.as_bytes());
        for odd in [
            "[ZoneTransfer]\r\nHostUrl=https://example.test/?ZoneId=3\r\n",
            "[Other]\r\nZoneId=3\r\n[ZoneTransfer]\r\nReferrerUrl=x\r\n",
            "[ZoneTransfer]\r\nZoneId=\r\n",
            "[ZoneTransfer]\r\nZoneId=three\r\n",
        ] {
            std::fs::write(zone_stream(&source), odd).unwrap();
            mark_from(&target, Some(&source)).unwrap();
            assert_eq!(read_zone(&target).unwrap(), INTERNET_ZONE.as_bytes(), "{odd:?}");
        }
        let huge = [INTERNET_ZONE.as_bytes(), &vec![b'x'; 70 * 1024]].concat();
        std::fs::write(zone_stream(&source), huge).unwrap();
        mark_from(&target, Some(&source)).unwrap();
        assert_eq!(read_zone(&target).unwrap(), INTERNET_ZONE.as_bytes());
    }
}
