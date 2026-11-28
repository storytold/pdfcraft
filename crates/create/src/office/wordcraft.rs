//! The WordCraft sidecar: word-processing documents to PDF through an installed WordCraft's
//! command-line tool, `wordcraft-cli convert <in> <out.pdf>`. WordCraft is the Craft word
//! processor; it reads the document (ECMA-376 / ISO/IEC 29500 for .docx), lays it out and
//! writes the PDF, so PdfCraft keeps no layout engine of its own.
//!
//! Each run gets its own temporary folder, a fixed input name (the document's own name never
//! reaches the command line), the same time limit as LibreOffice and a watched output size.

use super::native::{Run, WorkDir, run_limited};
use super::{MAX_PDF, office_extension};
use crate::CreateError;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// The extensions WordCraft opens (its README: .docx, legacy .doc, .odt and .rtf; templates and
/// macro-enabled packages are the same formats). Spreadsheets and presentations go to LibreOffice.
const OPENS: &[&str] = &["doc", "docx", "docm", "dot", "dotx", "dotm", "odt", "ott", "rtf"];

/// Whether WordCraft opens files with the Office extension `ext`.
pub(super) fn opens(ext: &str) -> bool {
    OPENS.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// The program name WordCraft installs.
#[cfg(windows)]
const PROGRAM: &str = "wordcraft-cli.exe";
#[cfg(not(windows))]
const PROGRAM: &str = "wordcraft-cli";

/// Where WordCraft's command-line tool is installed, if it is: `PDFCRAFT_WORDCRAFT`, then the
/// `PATH`, then the usual install folders.
pub(super) fn wordcraft() -> Option<PathBuf> {
    let defaults = default_locations(&|key| std::env::var_os(key));
    candidates(std::env::var_os("PDFCRAFT_WORDCRAFT"), std::env::var_os("PATH"), defaults).into_iter().find(|p| p.is_file())
}

/// Where to look, in order: the override, each absolute `PATH` folder, then `defaults`. A
/// relative `PATH` entry would resolve against whatever folder PdfCraft runs in (#7895), so it
/// is skipped.
pub(super) fn candidates(override_path: Option<OsString>, path: Option<OsString>, defaults: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = override_path.filter(|p| !p.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()).into_iter().collect();
    if let Some(path) = path {
        out.extend(std::env::split_paths(&path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(PROGRAM)));
    }
    out.extend(defaults);
    out
}

/// The usual install locations, given a way to read environment variables.
#[cfg(windows)]
pub(super) fn default_locations(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|key| env(key))
        .map(|dir| PathBuf::from(dir).join("WordCraft").join(PROGRAM))
        .collect();
    out.extend(env("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").join("WordCraft").join(PROGRAM)));
    out
}

/// The usual install locations, given a way to read environment variables.
#[cfg(target_os = "macos")]
pub(super) fn default_locations(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let app = Path::new("WordCraft.app/Contents/MacOS").join(PROGRAM);
    let mut out = vec![Path::new("/Applications").join(&app)];
    out.extend(env("HOME").map(|home| PathBuf::from(home).join("Applications").join(&app)));
    out
}

/// The usual install locations, given a way to read environment variables.
#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn default_locations(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ["/usr/bin", "/usr/local/bin", "/opt/wordcraft"].iter().map(|dir| Path::new(dir).join(PROGRAM)).collect();
    out.extend(env("HOME").map(|home| PathBuf::from(home).join(".local").join("bin").join(PROGRAM)));
    out
}

/// Convert with the WordCraft tool at `program`, giving up after `timeout`.
pub(super) fn convert_with(program: &Path, name: &str, bytes: &[u8], timeout: Duration) -> Result<Vec<u8>, CreateError> {
    convert_capped(program, name, bytes, timeout, MAX_PDF)
}

/// [`convert_with`] with the converted PDF's size limit given: the output folder is watched while
/// WordCraft runs, and the finished file is checked again.
pub(super) fn convert_capped(program: &Path, name: &str, bytes: &[u8], timeout: Duration, max_pdf: u64) -> Result<Vec<u8>, CreateError> {
    let too_large = || format!("the converted PDF is larger than {} MB", max_pdf / (1024 * 1024));
    let failed = |why: String| CreateError::Office(format!("{name}: {why}"));
    let ext = office_extension(name).filter(|e| opens(e)).ok_or_else(|| failed("WordCraft opens only word-processing documents".into()))?;
    let work = WorkDir::new().map_err(|e| failed(format!("couldn't make a temporary folder: {e}")))?;
    let input = work.0.join(format!("document.{ext}"));
    let out = work.0.join("out");
    let pdf = out.join("document.pdf");
    std::fs::write(&input, bytes).and_then(|()| std::fs::create_dir(&out)).map_err(|e| failed(format!("couldn't prepare the conversion: {e}")))?;

    let mut command = Command::new(program);
    command.arg("convert").arg(&input).arg(&pdf).current_dir(&work.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console window flashes up during the conversion.
        command.creation_flags(0x0800_0000);
    }
    let status = match run_limited(command, timeout, Some((&out, max_pdf))) {
        Ok(Run::Exited(status)) => status,
        Ok(Run::TooLarge) => return Err(failed(format!("{}; WordCraft was stopped", too_large()))),
        Ok(Run::TimedOut) => return Err(failed(format!("WordCraft took longer than {} seconds and was stopped", timeout.as_secs()))),
        Err(e) => return Err(failed(format!("couldn't start WordCraft ({}): {e}", program.display()))),
    };
    if !status.success() {
        return Err(failed(format!("WordCraft couldn't convert it ({status})")));
    }
    let size =
        std::fs::metadata(&pdf).map_err(|_| failed("WordCraft didn't produce a PDF; the file may be damaged or password-protected".into()))?.len();
    if size > max_pdf {
        return Err(failed(too_large()));
    }
    let bytes = std::fs::read(&pdf).map_err(|e| failed(format!("couldn't read the converted PDF: {e}")))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(failed("WordCraft's output isn't a PDF".into()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCX_HEAD: &[u8] = b"PK\x03\x04\x14\x00\x06\x00";

    #[test]
    fn wordcraft_takes_word_processing_files_only() {
        for ext in ["docx", "DOCX", "doc", "odt", "rtf", "dotm"] {
            assert!(opens(ext), "{ext}");
        }
        for ext in ["xlsx", "pptx", "odp", "ods", "pdf", ""] {
            assert!(!opens(ext), "{ext}");
        }
    }

    #[test]
    fn the_override_comes_first_then_absolute_path_folders_then_the_defaults() {
        let root = std::env::temp_dir();
        let (first, custom) = (root.join("first"), root.join("custom").join(PROGRAM));
        let path = std::env::join_paths([first.as_path(), Path::new("relative")]).unwrap();
        let found = candidates(Some(custom.clone().into()), Some(path), vec![root.join("default")]);
        assert_eq!(found, vec![custom, first.join(PROGRAM), root.join("default")]);
        // An empty or relative override is no override.
        assert_eq!(candidates(Some(OsString::new()), None, Vec::new()), Vec::<PathBuf>::new());
        assert_eq!(candidates(Some(OsString::from("wordcraft-cli")), None, Vec::new()), Vec::<PathBuf>::new());
    }

    #[test]
    fn default_locations_read_only_the_given_environment() {
        let found = default_locations(&|_| None);
        assert!(found.iter().all(|p| p.is_absolute()), "{found:?}");
    }

    #[test]
    fn a_missing_wordcraft_is_an_error_not_a_crash() {
        let missing = std::env::temp_dir().join("pdfcraft-no-such-wordcraft").join(PROGRAM);
        let error = convert_with(&missing, "Report.docx", DOCX_HEAD, Duration::from_secs(5)).unwrap_err();
        assert!(error.to_string().contains("couldn't start WordCraft"), "{error}");
    }

    #[test]
    fn a_spreadsheet_is_refused_before_anything_runs() {
        let error = convert_with(Path::new("never-run"), "Sheet.xlsx", DOCX_HEAD, Duration::from_secs(5)).unwrap_err();
        assert!(error.to_string().contains("word-processing"), "{error}");
    }

    #[test]
    fn a_wordcraft_that_makes_no_pdf_is_reported() {
        // This test binary stands in for WordCraft: it rejects the arguments and exits non-zero
        // without writing anything.
        let program = std::env::current_exe().unwrap();
        let error = convert_with(&program, "Report.docx", DOCX_HEAD, Duration::from_secs(60)).unwrap_err();
        assert!(error.to_string().contains("WordCraft"), "{error}");
    }

    /// A real conversion, when WordCraft is installed (skipped otherwise).
    #[test]
    fn wordcraft_converts_a_document_when_installed() {
        let Some(program) = wordcraft() else {
            eprintln!("skipped: WordCraft isn't installed");
            return;
        };
        let rtf = b"{\\rtf1\\ansi{\\fonttbl\\f0\\fswiss Helvetica;}\\f0\\pard Hello from PdfCraft.\\par}";
        let pdf = convert_with(&program, "hello.rtf", rtf, super::super::TIMEOUT).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }
}
