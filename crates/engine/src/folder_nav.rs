//! Moving between the PDF files beside the open document (#4267): the next or previous PDF in the
//! document's own folder, in natural filename order (`scan2.pdf` before `scan10.pdf`).
//!
//! Only regular files whose name ends in `.pdf` (in any letter case) count. Subfolders, names
//! starting with a dot, and on Windows files with the hidden or system attribute are left out.
//! The scan is not recursive, follows links as opening a file does, and is bounded so a huge or
//! slow folder cannot hold up a caller.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Most folder entries one navigation scan looks at, so a huge folder stays bounded.
pub const MAX_FOLDER_ENTRIES: usize = 10_000;

/// Why the next or previous PDF could not be found.
#[derive(Debug, thiserror::Error)]
pub enum FolderError {
    /// The document has no folder: it was never saved to a file.
    #[error("this document isn't saved in a folder")]
    NoFolder,
    /// The document's folder could not be listed, or an entry in it could not be read.
    #[error("couldn't read {folder}: {source}")]
    Read {
        /// The folder that could not be read.
        folder: PathBuf,
        /// The system's reason.
        #[source]
        source: std::io::Error,
    },
    /// The folder holds more entries than one scan looks at.
    #[error("the folder {folder} has more than {limit} entries")]
    TooMany {
        /// The folder with too many entries.
        folder: PathBuf,
        /// The number of entries the scan looks at.
        limit: usize,
    },
}

/// The PDF after (`forward`) or before the document at `current` in its folder. `None` at the
/// first or last PDF. A document that is no longer in the folder keeps its place by name.
pub fn neighbor(current: &Path, forward: bool) -> Result<Option<PathBuf>, FolderError> {
    neighbor_allowed(current, forward, |_| true)
}

/// [`neighbor`] over only the entries `allow` accepts. `allow` is asked of each visible PDF
/// entry's path before its metadata or link target is read, so a caller holding the folder to
/// its read root does not touch entries out of it.
pub fn neighbor_allowed(current: &Path, forward: bool, allow: impl Fn(&Path) -> bool) -> Result<Option<PathBuf>, FolderError> {
    neighbor_within(current, forward, MAX_FOLDER_ENTRIES, allow)
}

fn neighbor_within(current: &Path, forward: bool, limit: usize, allow: impl Fn(&Path) -> bool) -> Result<Option<PathBuf>, FolderError> {
    let Some(name) = current.file_name() else {
        return Err(FolderError::NoFolder);
    };
    let folder = match current.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        // A relative file name sits in the current folder; a root ("/", "C:\") has no folder above it.
        _ if current.is_absolute() => return Err(FolderError::NoFolder),
        _ => Path::new("."),
    };
    let entries = list_pdfs_within(folder, limit, allow)?;
    // The entry named as the current file first: a link beside it that resolves to the same
    // file (`a.pdf` -> `b.pdf` while `b.pdf` is open) does not take its place.
    let named = entries.iter().position(|entry| entry.file_name() == Some(name));
    if let Some(index) = named.or_else(|| entries.iter().position(|entry| same_file(entry, current))) {
        return Ok(if forward { entries.get(index + 1).cloned() } else { index.checked_sub(1).and_then(|before| entries.get(before).cloned()) });
    }
    // A file renamed or deleted since it was opened keeps its place by name.
    let key = name.to_string_lossy();
    Ok(if forward {
        entries.into_iter().find(|entry| natural_cmp(&name_key(entry), &key) == Ordering::Greater)
    } else {
        entries.into_iter().rev().find(|entry| natural_cmp(&name_key(entry), &key) == Ordering::Less)
    })
}

/// The visible PDF files directly inside `folder`, in navigation order. Fails when the folder
/// cannot be read or holds more than [`MAX_FOLDER_ENTRIES`] entries.
pub fn list_pdfs(folder: &Path) -> Result<Vec<PathBuf>, FolderError> {
    list_pdfs_within(folder, MAX_FOLDER_ENTRIES, |_| true)
}

fn list_pdfs_within(folder: &Path, limit: usize, allow: impl Fn(&Path) -> bool) -> Result<Vec<PathBuf>, FolderError> {
    let read = std::fs::read_dir(folder).map_err(|source| FolderError::Read { folder: folder.to_path_buf(), source })?;
    let mut entries = Vec::new();
    let mut seen = 0usize;
    for entry in read {
        let entry = entry.map_err(|source| FolderError::Read { folder: folder.to_path_buf(), source })?;
        seen += 1;
        if seen > limit {
            return Err(FolderError::TooMany { folder: folder.to_path_buf(), limit });
        }
        let name = entry.file_name();
        if !visible_pdf_name(&name) {
            continue;
        }
        let path = entry.path();
        // Asked before the metadata lookup follows the link, as opening the file would.
        if !allow(&path) {
            continue;
        }
        // Follows links, as opening the file does.
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            // Gone between the listing and this check: not a PDF of this folder any more.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(FolderError::Read { folder: folder.to_path_buf(), source }),
        };
        if !metadata.is_file() || skipped_attributes(&metadata) {
            continue;
        }
        entries.push(path);
    }
    entries.sort_by(|a, b| natural_cmp(&name_key(a), &name_key(b)).then_with(|| a.cmp(b)));
    Ok(entries)
}

/// A visible file name ending in `.pdf` in any letter case.
fn visible_pdf_name(name: &OsStr) -> bool {
    if name.to_string_lossy().starts_with('.') {
        return false;
    }
    Path::new(name).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

/// The file name for sorting and matching, lossily for non-Unicode names.
fn name_key(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default()
}

/// Whether two paths name the same file: equal, the same once resolved, or (on Windows) the same
/// path without letter case, which covers a file deleted or renamed since it was opened.
fn same_file(entry: &Path, current: &Path) -> bool {
    if entry == current {
        return true;
    }
    if let (Ok(entry), Ok(current)) = (entry.canonicalize(), current.canonicalize()) {
        return entry == current;
    }
    if cfg!(windows) {
        entry.to_string_lossy().to_lowercase() == current.to_string_lossy().to_lowercase()
    } else {
        entry.file_name() == current.file_name()
    }
}

/// Windows hidden and system files are not part of the visible folder.
fn skipped_attributes(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        hidden_or_system(metadata.file_attributes())
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

#[cfg(any(windows, test))]
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
#[cfg(any(windows, test))]
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

#[cfg(any(windows, test))]
fn hidden_or_system(attributes: u32) -> bool {
    attributes & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
}

/// File names in the order people expect: without letter case, numbers by value (`scan2` before
/// `scan10`), and names that differ only by letter case or leading zeros in a stable order.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a_lower: Vec<char> = a.chars().flat_map(char::to_lowercase).collect();
    let b_lower: Vec<char> = b.chars().flat_map(char::to_lowercase).collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a_lower.len() && j < b_lower.len() {
        let (ca, cb) = (a_lower[i], b_lower[j]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let a_start = i;
            let b_start = j;
            while i < a_lower.len() && a_lower[i].is_ascii_digit() {
                i += 1;
            }
            while j < b_lower.len() && b_lower[j].is_ascii_digit() {
                j += 1;
            }
            let a_number = without_leading_zeros(&a_lower[a_start..i]);
            let b_number = without_leading_zeros(&b_lower[b_start..j]);
            let order = a_number.len().cmp(&b_number.len()).then_with(|| a_number.cmp(b_number));
            if order != Ordering::Equal {
                return order;
            }
        } else {
            let order = ca.cmp(&cb);
            if order != Ordering::Equal {
                return order;
            }
            i += 1;
            j += 1;
        }
    }
    (a_lower.len() - i).cmp(&(b_lower.len() - j)).then_with(|| a.cmp(b))
}

fn without_leading_zeros(digits: &[char]) -> &[char] {
    let start = digits.iter().position(|&c| c != '0').unwrap_or(digits.len());
    &digits[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty folder under the temp dir, removed when dropped.
    struct TempFolder(PathBuf);

    impl TempFolder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("pdfcraft-folder-nav-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.path(name);
            std::fs::write(&path, b"%PDF-1.7").unwrap();
            path
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn numbers_sort_by_value_and_letters_without_case() {
        assert_eq!(natural_cmp("scan2.pdf", "scan10.pdf"), Ordering::Less);
        assert_eq!(natural_cmp("scan10.pdf", "scan2.pdf"), Ordering::Greater);
        assert_eq!(natural_cmp("Scan2.PDF", "scan10.pdf"), Ordering::Less);
        assert_eq!(natural_cmp("a2b", "a10a"), Ordering::Less, "the number decides before the following text");
        assert_eq!(natural_cmp("A.pdf", "a.pdf"), Ordering::Less, "names differing only by case keep a stable order");
        assert_eq!(natural_cmp("scan02.pdf", "scan2.pdf"), Ordering::Less);
        assert_eq!(natural_cmp("scan2.pdf", "scan2.pdf"), Ordering::Equal);
    }

    #[test]
    fn the_next_and_previous_pdfs_follow_natural_order() {
        let dir = TempFolder::new("order");
        dir.file("scan10.pdf");
        dir.file("scan2.pdf");
        let scan1 = dir.file("scan1.pdf");
        dir.file("notes.txt");
        dir.file("scan3.pdf.txt");
        std::fs::create_dir_all(dir.path("inner.pdf")).unwrap();

        assert_eq!(neighbor(&scan1, true).unwrap(), Some(dir.path("scan2.pdf")));
        assert_eq!(neighbor(&dir.path("scan2.pdf"), true).unwrap(), Some(dir.path("scan10.pdf")));
        assert_eq!(neighbor(&dir.path("scan10.pdf"), true).unwrap(), None, "the last PDF has no next");

        assert_eq!(neighbor(&dir.path("scan10.pdf"), false).unwrap(), Some(dir.path("scan2.pdf")));
        assert_eq!(neighbor(&dir.path("scan2.pdf"), false).unwrap(), Some(scan1.clone()));
        assert_eq!(neighbor(&scan1, false).unwrap(), None, "the first PDF has no previous");
    }

    #[test]
    fn only_visible_pdf_files_count_in_any_case() {
        let dir = TempFolder::new("visible");
        let a = dir.file("a.pdf");
        dir.file("B.PDF");
        dir.file("c.Pdf");
        dir.file(".d.pdf");
        dir.file("._a.pdf");
        dir.file(".pdf");
        dir.file("e.pdfx");
        dir.file("f.pdf");
        // A file named like a PDF that is really a folder is not a document.
        std::fs::create_dir_all(dir.path("folder.pdf")).unwrap();

        assert_eq!(neighbor(&a, true).unwrap(), Some(dir.path("B.PDF")));
        assert_eq!(neighbor(&dir.path("B.PDF"), true).unwrap(), Some(dir.path("c.Pdf")));
        assert_eq!(neighbor(&dir.path("c.Pdf"), true).unwrap(), Some(dir.path("f.pdf")));
        assert_eq!(neighbor(&dir.path("f.pdf"), true).unwrap(), None);
        assert_eq!(neighbor(&a, false).unwrap(), None);
    }

    #[test]
    fn a_file_gone_from_the_folder_keeps_its_place_by_name() {
        let dir = TempFolder::new("gone");
        let scan1 = dir.file("scan1.pdf");
        let scan3 = dir.file("scan3.pdf");
        let scan5 = dir.file("scan5.pdf");
        assert_eq!(neighbor(&scan3, true).unwrap(), Some(scan5.clone()), "the file in place moves to its neighbour");
        assert_eq!(neighbor(&scan3, false).unwrap(), Some(scan1.clone()));
        std::fs::remove_file(&scan3).unwrap();

        assert_eq!(neighbor(&scan3, true).unwrap(), Some(scan5.clone()), "deleted scan3 moves forward to scan5");
        assert_eq!(neighbor(&scan3, false).unwrap(), Some(scan1.clone()), "and backward to scan1");
        assert_eq!(neighbor(&dir.path("scan4.pdf"), true).unwrap(), Some(scan5.clone()), "a name never listed sits where it would be");
        assert_eq!(neighbor(&dir.path("scan4.pdf"), false).unwrap(), Some(scan1.clone()));
        assert_eq!(neighbor(&dir.path("scan0.pdf"), true).unwrap(), Some(scan1), "before the first listed file");
        assert_eq!(neighbor(&dir.path("scan0.pdf"), false).unwrap(), None);
        assert_eq!(neighbor(&dir.path("scan9.pdf"), true).unwrap(), None);
        assert_eq!(neighbor(&dir.path("scan9.pdf"), false).unwrap(), Some(scan5));
    }

    #[test]
    fn an_empty_folder_has_no_neighbor() {
        let dir = TempFolder::new("empty");
        assert_eq!(neighbor(&dir.path("missing.pdf"), true).unwrap(), None);
        assert_eq!(neighbor(&dir.path("missing.pdf"), false).unwrap(), None);
    }

    #[test]
    fn an_unsaved_document_and_a_root_have_no_folder() {
        assert!(matches!(neighbor(Path::new(""), true), Err(FolderError::NoFolder)));
        assert!(matches!(neighbor(Path::new("/"), true), Err(FolderError::NoFolder)));
    }

    #[test]
    fn an_unreadable_folder_reports_why() {
        let dir = TempFolder::new("unreadable");
        let missing = dir.path("missing").join("doc.pdf");
        match neighbor(&missing, true) {
            Err(FolderError::Read { folder, .. }) => assert_eq!(folder, dir.path("missing")),
            other => panic!("expected an unreadable-folder error, got {other:?}"),
        }
    }

    #[test]
    fn a_folder_above_the_scan_limit_is_refused() {
        let dir = TempFolder::new("limit");
        for name in ["a.pdf", "b.pdf", "c.pdf"] {
            dir.file(name);
        }
        match neighbor_within(&dir.path("a.pdf"), true, 2, |_| true) {
            Err(FolderError::TooMany { limit, .. }) => assert_eq!(limit, 2),
            other => panic!("expected the scan limit to be reported, got {other:?}"),
        }
        assert_eq!(neighbor_within(&dir.path("a.pdf"), true, 3, |_| true).unwrap(), Some(dir.path("b.pdf")));
    }

    #[test]
    fn only_allowed_entries_become_neighbors() {
        let dir = TempFolder::new("allowed");
        dir.file("a.pdf");
        dir.file("b.pdf");
        dir.file("c.pdf");
        let allow = |entry: &Path| entry.file_name() != Some(OsStr::new("b.pdf"));
        assert_eq!(neighbor_allowed(&dir.path("a.pdf"), true, allow).unwrap(), Some(dir.path("c.pdf")));
        assert_eq!(neighbor_allowed(&dir.path("c.pdf"), false, allow).unwrap(), Some(dir.path("a.pdf")));
        assert_eq!(neighbor_allowed(&dir.path("b.pdf"), true, allow).unwrap(), Some(dir.path("c.pdf")), "a hidden entry keeps its place by name");
    }

    #[test]
    fn the_entry_named_like_the_current_file_wins_over_an_alias() {
        let dir = TempFolder::new("alias");
        dir.file("b.pdf");
        let c = dir.file("c.pdf");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(dir.path("b.pdf"), dir.path("a.pdf")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(dir.path("b.pdf"), dir.path("a.pdf")).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;
        if !linked {
            eprintln!("skipped: symbolic links can't be made here");
            return;
        }
        // `a.pdf` resolves to `b.pdf`, which comes first in the listing: `b.pdf` keeps its own place.
        assert_eq!(neighbor(&dir.path("b.pdf"), true).unwrap(), Some(c.clone()));
        assert_eq!(neighbor(&c, false).unwrap(), Some(dir.path("b.pdf")));
    }

    #[test]
    fn windows_hidden_and_system_attributes_are_skipped() {
        assert!(hidden_or_system(FILE_ATTRIBUTE_HIDDEN));
        assert!(hidden_or_system(FILE_ATTRIBUTE_SYSTEM));
        assert!(hidden_or_system(FILE_ATTRIBUTE_HIDDEN | 0x20));
        assert!(!hidden_or_system(0), "an ordinary file is listed");
        assert!(!hidden_or_system(0x20), "the archive attribute is not hidden");
    }
}
