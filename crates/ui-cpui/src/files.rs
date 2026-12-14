//! Files: the native dialogs, saving, and handing a file or a link to the system.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cpui::{FileDialog, Ui};
use pdfcraft_engine::{DocId, Session};

use crate::text::{fill, tr};

/// The keys the file dialogs are opened under; a result comes back under the same key.
pub const OPEN: &str = "open";
pub const SAVE_AS: &str = "save-as";
pub const INSERT: &str = "insert-pages";
pub const REPLACE: &str = "replace-pages";
pub const COMBINE: &str = "combine";
pub const CREATE_FILE: &str = "create-file";
pub const CREATE_IMAGES: &str = "create-images";
pub const EXPORT: &str = "export";
pub const ATTACHMENT: &str = "save-attachment";
pub const IMPORT_DATA: &str = "import-data";
pub const IMPORT_COMMENTS: &str = "import-comments";

/// What the Open dialog offers: everything the engine can turn into a PDF.
const DOCUMENTS: &[&str] = &[
    "pdf", "docx", "doc", "xlsx", "xls", "pptx", "ppt", "odt", "ods", "odp", "rtf", "txt", "md", "png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp",
    "gif",
];

/// Asks for one or more documents to open.
pub fn ask_open(ui: &mut Ui<'_>) {
    ui.show_file_dialog(OPEN, FileDialog::open_files().title(tr("Open")).filter(tr("Documents"), DOCUMENTS).filter(tr("All files"), &["*"]));
}

/// Asks for one PDF, for a command that takes pages from another file.
pub fn ask_pdf(ui: &mut Ui<'_>, key: &str, title: &str) {
    ui.show_file_dialog(key, FileDialog::open_file().title(title).filter("PDF", &["pdf"]).filter(tr("All files"), &["*"]));
}

/// Asks for the images a new PDF is made from.
pub fn ask_images(ui: &mut Ui<'_>) {
    ui.show_file_dialog(
        CREATE_IMAGES,
        FileDialog::open_files()
            .title(tr("Create PDF from images"))
            .filter(tr("Images"), &["png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp", "gif"]),
    );
}

/// Asks where to save a document, suggesting a name.
pub fn ask_save_as(ui: &mut Ui<'_>, suggested: &str) {
    ui.show_file_dialog(SAVE_AS, FileDialog::save_file().title(tr("Save as")).file_name(suggested).filter("PDF", &["pdf"]));
}

/// Asks where to write an exported file.
pub fn ask_export(ui: &mut Ui<'_>, suggested: &str, extension: &str) {
    let filter = fill("{} files", &[&extension]);
    ui.show_file_dialog(EXPORT, FileDialog::save_file().title(tr("Export")).file_name(suggested).filter(&filter, &[extension]));
}

/// The paths a dialog returned, in the frame it closed.
pub fn chosen(ui: &Ui<'_>, key: &str) -> Option<Vec<PathBuf>> {
    ui.file_dialog_result(key).map(<[PathBuf]>::to_vec)
}

/// Saves the document to path: the bytes Save writes go to the file, then the engine rebases
/// the document onto what was written.
pub fn save(session: &mut Session, id: DocId, path: &str) -> Result<(), String> {
    let bytes = session.save_bytes(id).map_err(|why| why.to_string())?;
    std::fs::write(path, &*bytes).map_err(|why| format!("{path}: {why}"))?;
    session.mark_saved(id, bytes, Some(path.to_string())).map_err(|why| why.to_string())
}

/// Writes bytes to a file the user chose, without telling the engine.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|why| format!("{}: {why}", path.display()))
}

/// The name a file is saved under when it has none yet.
pub fn suggested_name(name: &str) -> String {
    if name.to_ascii_lowercase().ends_with(".pdf") { name.to_string() } else { format!("{name}.pdf") }
}

/// The same name with another extension, for an export.
pub fn with_extension(name: &str, extension: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{stem}.{extension}")
}

/// A path in the system's temporary folder.
pub fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

/// Hands a link to the system's browser. Only the schemes the engine allows reach here.
pub fn open_url(url: &str) -> Result<(), String> {
    std::process::Command::new("explorer").arg(url).spawn().map(|_| ()).map_err(|why| why.to_string())
}

/// Opens a file in the program the system has for it.
pub fn open_in_system(path: &Path) -> Result<(), String> {
    std::process::Command::new("explorer").arg(path).spawn().map(|_| ()).map_err(|why| why.to_string())
}

/// The size of a file in words, for the status bar and the properties.
pub fn file_size(bytes: usize) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit + 1 < UNITS.len() {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} {}", tr(UNITS[0])) } else { format!("{size:.1} {}", tr(UNITS[unit])) }
}

/// Reads a file into memory.
pub fn read(path: &Path) -> Result<Arc<Vec<u8>>, String> {
    std::fs::read(path).map(Arc::new).map_err(|why| format!("{}: {why}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggested_name_keeps_a_pdf_extension() {
        assert_eq!(suggested_name("report.pdf"), "report.pdf");
        assert_eq!(suggested_name("report"), "report.pdf");
    }

    #[test]
    fn an_export_name_swaps_the_extension() {
        assert_eq!(with_extension("report.pdf", "docx"), "report.docx");
        assert_eq!(with_extension("report", "txt"), "report.txt");
    }

    #[test]
    fn file_sizes_are_readable() {
        assert_eq!(file_size(512), format!("512 {}", tr("B")));
        assert_eq!(file_size(2048), format!("2.0 {}", tr("KB")));
        assert_eq!(file_size(5 * 1024 * 1024), format!("5.0 {}", tr("MB")));
    }
}
