//! The chips a question carries and the prompt built from them.

use craft::behavior::IconId;

use super::draft::{Picture, markers};
use super::face::icons;
use super::store::Turn;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One piece of context a question carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Chip {
    /// The whole PDF; `cache` is `None` while its page text is being written.
    ThisDoc {
        doc_path: Option<PathBuf>,
        name: String,
        cache: Option<PathBuf>,
    },
    /// The page on screen: its text and a picture.
    ThisPage {
        doc_path: Option<PathBuf>,
        name: String,
        page: usize,
        text: String,
        png: PathBuf,
    },
    /// Selected text with an optional note.
    Text {
        doc_path: Option<PathBuf>,
        name: String,
        page: usize,
        quote: String,
        note: String,
        quads: Vec<[f64; 8]>,
    },
    /// A rectangle of a page, as a picture, with an optional note.
    Area {
        doc_path: Option<PathBuf>,
        name: String,
        page: usize,
        rect: [f32; 4],
        png: PathBuf,
        note: String,
    },
    File {
        path: PathBuf,
    },
    /// Text selected in the conversation itself.
    Said {
        quote: String,
    },
}

impl Chip {
    /// What the chip is called in the panel. Page numbers are counted from 1.
    pub fn label(&self) -> String {
        let with_page = |text: &str, page: usize| crate::i18n::fmt(text, &[("page", &(page + 1).to_string())]);
        match self {
            Chip::ThisDoc { name, .. } => name.clone(),
            Chip::ThisPage { page, .. } => with_page(tl!("This page, page {page}"), *page),
            Chip::Text { page, quote, .. } => format!("{} {}", with_page(tl!("p. {page}"), *page), quoted(quote)),
            Chip::Area { page, .. } => with_page(tl!("Page {page} area"), *page),
            Chip::File { path } => file_name(path),
            Chip::Said { quote } => quoted(quote),
        }
    }

    /// The icon that goes with the label.
    pub(super) fn icon(&self) -> IconId {
        match self {
            Chip::ThisDoc { .. } => icons::DOCUMENT,
            Chip::ThisPage { .. } => icons::FILE,
            Chip::Text { .. } | Chip::Said { .. } => icons::QUOTE,
            Chip::Area { .. } => icons::CROP,
            Chip::File { path } if path.is_dir() => icons::FOLDER,
            Chip::File { .. } => icons::CLIP,
        }
    }

    /// Whether the two add the same document, page or file. Comments are never the same.
    pub(super) fn is_same(&self, other: &Chip) -> bool {
        match (self, other) {
            (Chip::ThisDoc { doc_path: a, name: x, .. }, Chip::ThisDoc { doc_path: b, name: y, .. }) => (a, x) == (b, y),
            (Chip::ThisPage { doc_path: a, name: x, page: p, .. }, Chip::ThisPage { doc_path: b, name: y, page: q, .. }) => (a, x, p) == (b, y, q),
            (Chip::File { path: a }, Chip::File { path: b }) => a == b,
            _ => false,
        }
    }

    /// The page the chip was made on, counted from 0.
    pub fn page(&self) -> Option<usize> {
        match self {
            Chip::ThisPage { page, .. } | Chip::Text { page, .. } | Chip::Area { page, .. } => Some(*page),
            Chip::ThisDoc { .. } | Chip::File { .. } | Chip::Said { .. } => None,
        }
    }

    /// False while the document's cache is still being written.
    pub fn ready(&self) -> bool {
        !matches!(self, Chip::ThisDoc { cache: None, .. })
    }

    pub fn doc_path(&self) -> Option<&Path> {
        match self {
            Chip::ThisDoc { doc_path, .. } | Chip::ThisPage { doc_path, .. } | Chip::Text { doc_path, .. } | Chip::Area { doc_path, .. } => {
                doc_path.as_deref()
            }
            Chip::File { .. } | Chip::Said { .. } => None,
        }
    }
}

/// `text` on one line, in quotation marks.
pub(super) fn quoted(text: &str) -> String {
    format!("“{}”", text.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(super) fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// Tells Claude what the chips below it mean.
pub const PREAMBLE: &str = "You are answering a question about PDF documents open in PdfCraft. Below the question may come context blocks. \
A \"@this-doc\" block names a cache folder with index.md (path, title, outline) and one pNNNN.md file of text per page: Grep and Read only the pages \
you need, and read every page only when the question is about the whole document. The pdfcraft tools (text_find, text_extract, page_extract) work on \
the original PDF. A \"Folder:\" line names a folder you may search. Quoted comments carry their page numbers. Pictures are PNG paths: Read them to \
see them. Cite the page for each fact you take from a document, in square brackets right after it: [p. 3], or [p. 3-5] for a range. When the question \
is about more than one document, put the file name first: [Lecture 04.pdf, p. 3]. Use the PDF's page positions, counted from 1, and cite only pages \
you have read.";

fn path_text(path: Option<&Path>) -> String {
    path.map_or_else(|| "(unsaved)".to_owned(), |p| p.display().to_string())
}

fn note_line(note: &str) -> String {
    if note.is_empty() { String::new() } else { format!("Comment: {note}\n") }
}

/// `question` with the file of each picture in its marker, and how to look at them.
pub fn with_pictures(question: &str, pictures: &[Picture]) -> String {
    let found = markers(question, pictures);
    if found.is_empty() {
        return question.to_owned();
    }
    let mut out = String::from("(The pictures in this question are PNG files, named where they belong in the text: Read each one to see it.)\n");
    let mut done = 0;
    for (range, picture) in found {
        out.push_str(&question[done..range.start]);
        out.push_str(&format!("[Image {}: {}]", picture.n, picture.png.display()));
        done = range.end;
    }
    out.push_str(&question[done..]);
    out
}

/// What was asked and answered in `turns`, for a conversation that `claude` can't continue itself. Empty when there is
/// nothing to tell.
pub fn recap(turns: &[Turn]) -> String {
    let mut out = String::new();
    for turn in turns {
        let question = with_pictures(&turn.question, &turn.images);
        out.push_str(&format!("Question: {question}\nAnswer: {}\n\n", if turn.answer.is_empty() { "(none)" } else { &turn.answer }));
    }
    out
}

/// `prompt` after what was said before it.
pub fn after_recap(recap: &str, prompt: &str) -> String {
    if recap.is_empty() {
        return prompt.to_owned();
    }
    format!("Earlier in this conversation:\n<earlier>\n{recap}</earlier>\n\n{prompt}")
}

/// The prompt of a turn: the preamble, a block per chip in order, then the question.
pub fn build_prompt(chips: &[Chip], question: &str) -> String {
    let question = question.trim();
    if chips.is_empty() {
        return question.to_owned();
    }
    let mut out = format!("{PREAMBLE}\n\n");
    for chip in chips {
        let block = match chip {
            Chip::ThisDoc { doc_path, name, cache } => {
                let cache = cache.as_ref().map_or_else(|| "(not ready)".to_owned(), |c| c.display().to_string());
                format!("@this-doc: {name}\nFile: {}\nText cache folder: {cache} (start with index.md)\n", path_text(doc_path.as_deref()))
            }
            Chip::ThisPage { doc_path, name, page, text, png } => format!(
                "@this-page: {name}, page {}\nFile: {}\nPicture: {}\nPage text:\n\"\"\"\n{text}\n\"\"\"\n",
                page + 1,
                path_text(doc_path.as_deref()),
                png.display()
            ),
            Chip::Text { doc_path, name, page, quote, note, .. } => format!(
                "Selected text in {name}, page {}\nFile: {}\n\"\"\"\n{quote}\n\"\"\"\n{}",
                page + 1,
                path_text(doc_path.as_deref()),
                note_line(note)
            ),
            Chip::Area { doc_path, name, page, rect, png, note } => format!(
                "Area of {name}, page {}, rectangle {rect:?}\nFile: {}\nPicture: {}\n{}",
                page + 1,
                path_text(doc_path.as_deref()),
                png.display(),
                note_line(note)
            ),
            Chip::File { path } if path.is_dir() => format!("Folder: {}\n", path.display()),
            Chip::File { path } => format!("File: {}\n", path.display()),
            Chip::Said { quote } => format!("Selected text from this conversation, which the question is about:\n\"\"\"\n{quote}\n\"\"\"\n"),
        };
        out.push_str(&block);
        out.push('\n');
    }
    if question.is_empty() {
        out.push_str("Question: (none) Describe what the context above shows.");
    } else {
        out.push_str(&format!("Question: {question}"));
    }
    out
}

/// The folders Claude may read for these chips: the cache root and each referenced folder.
pub fn dirs_for(chips: &[Chip], cache_root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![cache_root.to_path_buf()];
    for chip in chips {
        dirs.extend(chip.doc_path().and_then(Path::parent).map(Path::to_path_buf));
        match chip {
            // A folder is read as itself; its parent is not Claude's to read.
            Chip::File { path } if path.is_dir() => dirs.push(path.clone()),
            Chip::File { path } | Chip::ThisPage { png: path, .. } | Chip::Area { png: path, .. } => {
                dirs.extend(path.parent().map(Path::to_path_buf));
            }
            _ => {}
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_come_before_the_question_in_order() {
        let chips = vec![
            Chip::Text {
                doc_path: Some("/d/a.pdf".into()),
                name: "a.pdf".into(),
                page: 3,
                quote: "Let x be".into(),
                note: "why?".into(),
                quads: vec![],
            },
            Chip::File { path: "/d/notes.md".into() },
        ];
        let p = build_prompt(&chips, "  explain  ");
        assert!(p.starts_with(PREAMBLE));
        assert!(p.find("Let x be") < p.find("/d/notes.md") && p.find("/d/notes.md") < p.find("explain"));
        assert!(p.contains("page 4") && p.contains("why?"));
    }

    #[test]
    fn each_picture_is_named_where_it_was_pasted() {
        let pictures = [Picture { n: 1, png: "/c/1.png".into() }, Picture { n: 2, png: "/c/2.png".into() }];
        let p = with_pictures("is [Image 2] like [Image 1]?", &pictures);
        assert!(p.ends_with("\nis [Image 2: /c/2.png] like [Image 1: /c/1.png]?"), "{p}");
        assert_eq!(with_pictures("[Image 3]", &pictures), "[Image 3]", "typed, not pasted");
    }

    #[test]
    fn this_doc_sends_the_cache_folder_not_the_text() {
        let p = build_prompt(&[Chip::ThisDoc { doc_path: None, name: "Untitled".into(), cache: Some("/c/abc".into()) }], "q");
        assert!(p.contains("/c/abc") && p.contains("(unsaved)"));
    }

    #[test]
    fn a_question_with_no_chips_is_sent_as_typed() {
        assert_eq!(build_prompt(&[], " hi "), "hi");
    }

    #[test]
    fn dirs_cover_the_cache_and_each_referenced_folder_once() {
        let chips = vec![
            Chip::File { path: "/d/x.md".into() },
            Chip::Area {
                doc_path: Some("/d/a.pdf".into()),
                name: "a.pdf".into(),
                page: 0,
                rect: [0.0; 4],
                png: "/c/shots/1.png".into(),
                note: String::new(),
            },
        ];
        assert_eq!(dirs_for(&chips, Path::new("/c")), vec![PathBuf::from("/c"), PathBuf::from("/c/shots"), PathBuf::from("/d")]);
    }

    #[test]
    fn a_folder_is_called_a_folder() {
        let dir = crate::claude::tmp::dir();
        let file = dir.path().join("a.md");
        std::fs::write(&file, "").unwrap();
        let p = build_prompt(&[Chip::File { path: dir.path().to_path_buf() }, Chip::File { path: file.clone() }], "q");
        assert!(p.contains(&format!("Folder: {}\n", dir.path().display())));
        assert!(p.contains(&format!("File: {}\n", file.display())));
    }

    #[test]
    fn a_folder_chip_grants_the_folder_not_its_parent() {
        let dir = crate::claude::tmp::dir();
        let dirs = dirs_for(&[Chip::File { path: dir.path().to_path_buf() }], Path::new("/c"));
        assert!(dirs.contains(&dir.path().to_path_buf()));
        assert!(!dirs.contains(&dir.path().parent().unwrap().to_path_buf()));
    }
}
