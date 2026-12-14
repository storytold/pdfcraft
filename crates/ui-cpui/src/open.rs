//! Opening files off the frame thread.
//!
//! Reading a file, converting an Office or image document and parsing a PDF all take time, so
//! they run on a worker: it hands back a prepared document, which the frame thread commits with
//! Session::commit_open. A password-protected file comes back unopened, for the frame thread to
//! ask for the password and try again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use cpui::Waker;
use pdfcraft_engine::{OpenContext, PreparedDocument, Session};
use pdfcraft_render::OpenError;

/// What the worker made of a file.
pub enum Opened {
    /// A parsed document, ready to be committed. Boxed: it is far larger than the other
    /// variants, and a job's result is waiting on a channel for a while.
    Ready(Box<PreparedDocument>),
    /// The file is encrypted and no password was given.
    NeedsPassword { name: String, path: Option<String>, bytes: Arc<Vec<u8>> },
    /// The file is encrypted and the password was wrong.
    WrongPassword { name: String, path: Option<String>, bytes: Arc<Vec<u8>> },
    /// The file could not be read, converted or parsed.
    Failed(String),
}

/// A file being opened.
pub struct OpenJob {
    pub name: String,
    pub path: Option<String>,
    pub result: Receiver<Opened>,
}

/// The name a document is shown under.
pub fn display_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// The name of a document made from name, with a .pdf extension.
fn pdf_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{stem}.pdf")
}

/// Parses bytes that are already in memory.
pub fn prepare(context: &OpenContext, name: String, path: Option<String>, bytes: Arc<Vec<u8>>, password: Option<&str>) -> Opened {
    match context.prepare_open(name.clone(), path.clone(), bytes.clone(), password) {
        Ok(prepared) => Opened::Ready(Box::new(prepared)),
        Err(OpenError::NeedsPassword) => Opened::NeedsPassword { name, path, bytes },
        Err(OpenError::WrongPassword) => Opened::WrongPassword { name, path, bytes },
        Err(why) => Opened::Failed(why.to_string()),
    }
}

/// Turns whatever a file holds into PDF bytes: a PDF is kept as it is, anything else (an image,
/// a Word, Excel, PowerPoint, OpenDocument or RTF file) is converted. Converting an Office
/// document runs an installed LibreOffice for seconds, so this only belongs on a worker.
pub fn as_pdf(name: &str, bytes: Arc<Vec<u8>>) -> Result<Arc<Vec<u8>>, String> {
    if pdfcraft_render::looks_like_pdf(&bytes) {
        return Ok(bytes);
    }
    let session = Session::new();
    session.convert_to_pdf(name, &bytes).map(|(_, pdf)| pdf).map_err(|why| why.to_string())
}

/// Opens the file at path on a worker thread.
pub fn start_file(context: OpenContext, waker: Waker, path: PathBuf) -> OpenJob {
    let name = display_name(&path);
    let (sender, result) = channel();
    let shown = name.clone();
    let path_text = path.to_string_lossy().into_owned();
    crate::worker::run(waker, move || {
        let opened = match std::fs::read(&path) {
            Ok(read) => match as_pdf(&name, Arc::new(read)) {
                Ok(pdf) => {
                    let path = Some(path.to_string_lossy().into_owned());
                    prepare(&context, pdf_name(&name), path, pdf, None)
                }
                Err(why) => Opened::Failed(why),
            },
            Err(why) => Opened::Failed(format!("{}: {why}", path.display())),
        };
        let _ = sender.send(opened);
    });
    OpenJob { name: shown, path: Some(path_text), result }
}

/// Opens bytes that are already in memory on a worker thread.
pub fn start_bytes(context: OpenContext, waker: Waker, name: String, path: Option<String>, bytes: Arc<Vec<u8>>, password: Option<String>) -> OpenJob {
    let (sender, result) = channel();
    let shown = name.clone();
    crate::worker::run(waker, move || {
        let opened = match as_pdf(&name, bytes) {
            Ok(pdf) => prepare(&context, pdf_name(&name), path, pdf, password.as_deref()),
            Err(why) => Opened::Failed(why),
        };
        let _ = sender.send(opened);
    });
    OpenJob { name: shown, path: None, result }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_converted_document_is_named_after_its_source() {
        assert_eq!(pdf_name("report.docx"), "report.pdf");
        assert_eq!(pdf_name("scan"), "scan.pdf");
        assert_eq!(pdf_name("a.b.png"), "a.b.pdf");
    }

    #[test]
    fn pdf_bytes_are_kept_as_they_are() {
        let bytes = Arc::new(b"%PDF-1.7\n%%EOF\n".to_vec());
        assert!(Arc::ptr_eq(&as_pdf("x.pdf", bytes.clone()).expect("a PDF is kept"), &bytes));
    }
}
