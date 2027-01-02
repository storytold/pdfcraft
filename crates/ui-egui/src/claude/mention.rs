//! The @ menu of the input box: what a typed `@word` can add.

use std::path::{Component, Path, PathBuf};

/// What the @ menu offers.
#[derive(Clone, Debug, PartialEq)]
pub enum Candidate {
    ThisPage,
    ThisDoc,
    /// A PDF open in PdfCraft.
    Open(PathBuf),
    /// Another file in the active document's folder.
    Folder(PathBuf),
    /// A path typed out.
    Typed(PathBuf),
}

fn name_matches(path: &Path, needle: &str) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(needle))
}

/// The files of `dir` by name, hidden ones left out.
pub fn files_of(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    files.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    files
}

/// The menu for the text after `@`: with a `document`, its page and all of it; the open PDFs; the files of the active
/// folder; then a typed path.
pub fn candidates(query: &str, document: bool, open: &[PathBuf], folder: Option<(&Path, &[PathBuf])>, home: &Path) -> Vec<Candidate> {
    let needle = query.to_lowercase();
    let is = |names: [&str; 2]| document && names.iter().any(|n| n.to_lowercase().contains(&needle));
    let mut out = Vec::new();
    if is(["this-page", tl!("This page")]) {
        out.push(Candidate::ThisPage);
    }
    if is(["this-doc", tl!("Whole document")]) {
        out.push(Candidate::ThisDoc);
    }
    out.extend(open.iter().filter(|p| name_matches(p, &needle)).cloned().map(Candidate::Open));
    let (dir, files) = folder.unzip();
    out.extend(files.unwrap_or_default().iter().filter(|p| name_matches(p, &needle) && !open.contains(p)).take(50).cloned().map(Candidate::Folder));
    if query.contains('/') || query.starts_with('~') {
        out.push(Candidate::Typed(resolve(query, dir, home)));
    }
    out
}

/// A typed path as an absolute one: `~` is the home folder, a relative path starts at the active folder (or home),
/// and `..` is applied without touching the disk.
pub fn resolve(input: &str, active_dir: Option<&Path>, home: &Path) -> PathBuf {
    let full = if let Some(rest) = input.strip_prefix("~/") {
        home.join(rest)
    } else if input == "~" {
        home.to_path_buf()
    } else if Path::new(input).is_absolute() {
        PathBuf::from(input)
    } else {
        active_dir.unwrap_or(home).join(input)
    };
    let mut out = PathBuf::new();
    for part in full.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The `@` word that ends at `caret`: (byte offset of the `@`, the text after it).
pub fn query_at_caret(text: &str, caret: usize) -> Option<(usize, &str)> {
    let before = text.get(..caret)?;
    let start = before.rfind(char::is_whitespace).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    let word = &before[start..];
    word.strip_prefix('@').map(|q| (start, q))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::tmp;

    #[test]
    fn specials_then_open_pdfs_then_the_folder() {
        let dir = tmp::dir();
        std::fs::write(dir.path().join("ref.pdf"), b"").unwrap();
        std::fs::write(dir.path().join("a.pdf"), b"").unwrap();
        let open = vec![dir.path().join("a.pdf")];
        let c = candidates("", true, &open, Some((dir.path(), &files_of(dir.path()))), Path::new("/h"));
        assert_eq!(&c[..3], &[Candidate::ThisPage, Candidate::ThisDoc, Candidate::Open(dir.path().join("a.pdf"))]);
        assert!(c.contains(&Candidate::Folder(dir.path().join("ref.pdf"))));
        assert!(!c.contains(&Candidate::Folder(dir.path().join("a.pdf"))), "an open PDF is listed once");
    }

    #[test]
    fn typing_filters_by_name_and_a_path_is_offered_as_typed() {
        assert_eq!(candidates("this-p", true, &[], None, Path::new("/h")), vec![Candidate::ThisPage]);
        assert_eq!(candidates("this-p", false, &[], None, Path::new("/h")), vec![], "there is no page without a document");
        let c = candidates("../x.pdf", true, &[], Some((Path::new("/w/d"), &[])), Path::new("/h"));
        assert_eq!(c.last(), Some(&Candidate::Typed("/w/x.pdf".into())));
    }

    #[test]
    fn relative_paths_start_at_the_active_folder_then_home() {
        assert_eq!(resolve("n.md", Some(Path::new("/w")), Path::new("/h")), PathBuf::from("/w/n.md"));
        assert_eq!(resolve("n.md", None, Path::new("/h")), PathBuf::from("/h/n.md"));
        assert_eq!(resolve("~/n.md", None, Path::new("/h")), PathBuf::from("/h/n.md"));
        assert_eq!(resolve("/abs/n.md", Some(Path::new("/w")), Path::new("/h")), PathBuf::from("/abs/n.md"));
    }

    #[test]
    fn the_at_word_under_the_caret_is_found() {
        assert_eq!(query_at_caret("see @no", 7), Some((4, "no")));
        assert_eq!(query_at_caret("mail a@b c", 10), None);
    }
}
