//! Office documents (Word, Excel, PowerPoint, OpenDocument, RTF) to PDF through an installed
//! LibreOffice, run as a separate process: the "LibreOffice sidecar" of
//! `docs/file-format-parity.md`. PdfCraft never parses these formats itself.
//!
//! Detection ([`is_office`]) is pure and works everywhere. Conversion ([`office_to_pdf`]) runs
//! only on desktop builds: each run gets its own temporary folder and a fresh LibreOffice
//! profile with macros and untrusted links turned off, and is stopped after [`TIMEOUT`].

use crate::CreateError;

/// File extensions of the Office documents converted through LibreOffice.
pub const OFFICE_EXTENSIONS: &[&str] = &[
    // Word and Writer
    "doc", "docx", "docm", "dot", "dotx", "dotm", "odt", "ott", "rtf", //
    // Excel and Calc
    "xls", "xlsx", "xlsm", "xlt", "xltx", "xltm", "ods", "ots", //
    // PowerPoint and Impress
    "ppt", "pptx", "pptm", "pot", "potx", "potm", "pps", "ppsx", "ppsm", "odp", "otp",
];

/// The OLE compound-file signature of Office 97–2003 files (`.doc`, `.xls`, `.ppt`).
const OLE: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// The longest a conversion may run before LibreOffice is stopped. A fresh profile costs a
/// few seconds on its own; large spreadsheets take longer.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The largest PDF read back from LibreOffice.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const MAX_PDF: u64 = 512 * 1024 * 1024;

/// `name`'s extension as it appears in [`OFFICE_EXTENSIONS`], if it is one.
fn office_extension(name: &str) -> Option<&'static str> {
    let (_, ext) = name.rsplit_once('.')?;
    OFFICE_EXTENSIONS.iter().copied().find(|e| ext.eq_ignore_ascii_case(e))
}

/// Whether `bytes` named `name` is an Office document: an Office extension, and the bytes start
/// like one (an OLE compound file, a ZIP package as OOXML and OpenDocument are, or RTF).
pub fn is_office(name: &str, bytes: &[u8]) -> bool {
    office_extension(name).is_some() && (bytes.starts_with(OLE) || bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"{\\rtf"))
}

/// Convert the Office document `bytes` named `name` to PDF bytes with LibreOffice.
#[cfg(target_arch = "wasm32")]
pub fn office_to_pdf(name: &str, _bytes: &[u8]) -> Result<Vec<u8>, CreateError> {
    Err(CreateError::Office(format!("{name}: Office documents open only in the desktop app, which converts them with LibreOffice")))
}

/// Convert the Office document `bytes` named `name` to PDF bytes with LibreOffice.
#[cfg(not(target_arch = "wasm32"))]
pub fn office_to_pdf(name: &str, bytes: &[u8]) -> Result<Vec<u8>, CreateError> {
    native::check_override(name, std::env::var_os("PDFCRAFT_SOFFICE").as_deref())?;
    let program = native::libreoffice().ok_or_else(|| {
        CreateError::Office(format!(
            "{name}: opening Word, Excel and PowerPoint files needs LibreOffice, which isn't installed (get it free from libreoffice.org)"
        ))
    })?;
    native::convert_with(&program, name, bytes, TIMEOUT)
}

/// Where LibreOffice is installed, if it is: `PDFCRAFT_SOFFICE`, then the `PATH`, then the
/// usual install folders. A `PDFCRAFT_SOFFICE` or `PATH` entry that isn't a full path is skipped
/// here without an error; only [`office_to_pdf`] reports a `PDFCRAFT_SOFFICE` that isn't a full
/// path as an error.
#[cfg(not(target_arch = "wasm32"))]
pub fn libreoffice() -> Option<std::path::PathBuf> {
    native::libreoffice()
}

/// What a program run by [`run_captured`] did.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub enum Captured {
    /// It ended by itself; its output, and whether it reported success.
    Ended {
        success: bool,
        stdout: String,
        stderr: String,
    },
    TimedOut,
    Cancelled,
    /// It wrote more than the limit and was stopped.
    TooLarge,
}

/// Runs `command` in a new private folder that is removed afterwards, with `input` on its standard
/// input. It and every process it started are stopped after `timeout`, once `cancelled` answers
/// true, or once it has written more than `max_output` bytes. Its standard streams are files, so
/// a program that writes a lot never blocks on a full pipe.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_captured(
    command: std::process::Command,
    input: &str,
    timeout: std::time::Duration,
    max_output: u64,
    cancelled: &dyn Fn() -> bool,
) -> std::io::Result<Captured> {
    native::run_captured(command, input, timeout, max_output, cancelled)
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::{Captured, CreateError, MAX_PDF, office_extension};
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    /// The program names LibreOffice installs on the `PATH`.
    #[cfg(windows)]
    const PATH_NAMES: &[&str] = &["soffice.exe"];
    #[cfg(not(windows))]
    const PATH_NAMES: &[&str] = &["soffice", "libreoffice"];

    pub(super) fn libreoffice() -> Option<PathBuf> {
        let defaults = default_locations(&|key| std::env::var_os(key));
        candidates(std::env::var_os("PDFCRAFT_SOFFICE"), std::env::var_os("PATH"), defaults).into_iter().find(|p| p.is_file())
    }

    /// A full path to soffice on this platform, for the advice in [`check_override`]'s error.
    #[cfg(windows)]
    pub(super) const EXAMPLE: &str = r"C:\Program Files\LibreOffice\program\soffice.exe";
    #[cfg(target_os = "macos")]
    pub(super) const EXAMPLE: &str = "/Applications/LibreOffice.app/Contents/MacOS/soffice";
    #[cfg(not(any(windows, target_os = "macos")))]
    pub(super) const EXAMPLE: &str = "/usr/bin/soffice";

    /// Refuse a `PDFCRAFT_SOFFICE` that isn't a full path with an error that says what to fix,
    /// rather than skipping it and reporting that LibreOffice is missing. That covers a relative
    /// path, a Windows path from the root folder without its drive (`\Program Files\…`), and a
    /// value with quotes around it, which the environment keeps as part of the path. (A relative
    /// `PATH` entry is still skipped silently: it is common and not something the user set for
    /// PdfCraft.)
    pub(super) fn check_override(name: &str, override_path: Option<&std::ffi::OsStr>) -> Result<(), CreateError> {
        match override_path {
            Some(p) if !p.is_empty() && !Path::new(p).is_absolute() => Err(CreateError::Office(format!(
                "{name}: PDFCRAFT_SOFFICE is \"{}\", which isn't a full path. Set it to the full path of soffice, from the {} and without quotes, such as {EXAMPLE}",
                p.to_string_lossy(),
                if cfg!(windows) { "drive letter" } else { "root folder (/)" },
            ))),
            _ => Ok(()),
        }
    }

    /// The `PATH` LibreOffice runs with: the absolute entries of `path`, in order, or `None` (no
    /// `PATH` at all) when there are none. A relative entry would resolve against the folder the
    /// launcher runs in, and the work folder's parent may be a shared temporary folder, where
    /// anyone can plant a `dirname` for the launcher script to run.
    pub(super) fn child_path(path: Option<OsString>) -> Option<OsString> {
        let path = path?;
        let kept: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute() && std::env::join_paths([d]).is_ok()).collect();
        if kept.is_empty() { None } else { std::env::join_paths(kept).ok() }
    }

    /// Where to look, in order: the override, each `PATH` folder, then `defaults`. A relative
    /// override or `PATH` entry is skipped: it would resolve against the working folder, where a
    /// planted program could run instead of LibreOffice.
    pub(super) fn candidates(override_path: Option<OsString>, path: Option<OsString>, defaults: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = override_path.filter(|p| !p.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()).into_iter().collect();
        if let Some(path) = path {
            for dir in std::env::split_paths(&path).filter(|d| d.is_absolute()) {
                out.extend(PATH_NAMES.iter().map(|name| dir.join(name)));
            }
        }
        out.extend(defaults);
        out
    }

    /// The usual install locations, given a way to read environment variables.
    #[cfg(windows)]
    pub(super) fn default_locations(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|key| env(key))
            .map(PathBuf::from)
            // A relative folder would resolve against the working folder, as a relative override
            // or `PATH` entry would: it is skipped.
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("LibreOffice").join("program").join("soffice.exe"))
            .collect()
    }

    /// The usual install locations, given a way to read environment variables.
    #[cfg(target_os = "macos")]
    pub(super) fn default_locations(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        let app = Path::new("LibreOffice.app/Contents/MacOS/soffice");
        let mut out = vec![Path::new("/Applications").join(app)];
        // A relative `HOME` is skipped, as a relative override or `PATH` entry is.
        out.extend(env("HOME").map(PathBuf::from).filter(|home| home.is_absolute()).map(|home| home.join("Applications").join(app)));
        out
    }

    /// The usual install locations, given a way to read environment variables.
    #[cfg(not(any(windows, target_os = "macos")))]
    pub(super) fn default_locations(_env: &dyn Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        [
            "/usr/bin/soffice",
            "/usr/bin/libreoffice",
            "/usr/local/bin/soffice",
            "/usr/local/bin/libreoffice",
            "/usr/lib/libreoffice/program/soffice",
            "/opt/libreoffice/program/soffice",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }

    /// The fresh profile's settings: no macros at all, no links to untrusted locations, and
    /// linked content in Writer and Calc documents (sections, files, external data) never
    /// updated on load, so a document can't make LibreOffice fetch from the network or a share.
    /// The two `Link` settings number "Never" differently (Writer.xcs: 0 Always, 1 On request,
    /// 2 Never; Calc.xcs: 0 Always, 1 Never, 2 On request). Impress has no such setting.
    pub(super) const PROFILE_SETTINGS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop></item>
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop></item>
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop></item>
<item oor:path="/org.openoffice.Office.Writer/Content/Update"><prop oor:name="Link" oor:op="fuse"><value>2</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Content/Update"><prop oor:name="Link" oor:op="fuse"><value>1</value></prop></item>
</oor:items>
"#;

    /// A private temporary folder, removed (with everything in it) when dropped.
    pub(super) struct WorkDir(pub(super) PathBuf);

    impl WorkDir {
        pub(super) fn new() -> std::io::Result<Self> {
            Self::in_folder(&std::env::temp_dir())
        }

        /// A new folder in `base`, named by its full path: LibreOffice runs in it, so a relative
        /// path (a relative `TMPDIR`) would name a folder inside itself in LibreOffice's arguments.
        pub(super) fn in_folder(base: &Path) -> std::io::Result<Self> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
            let dir = std::path::absolute(base.join(format!("pdfcraft-office-{}-{n}-{nanos}", std::process::id())))?;
            // Not recursive: a folder that already exists is not ours. Owner-only on Unix, where the
            // temporary folder is shared: the document and its PDF are not for other users.
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for WorkDir {
        fn drop(&mut self) {
            // On Windows a `soffice.bin` that outlives the launcher can still hold the folder as
            // its current folder (or hold files in it) for a moment, so a first removal may fail.
            // Retry briefly; a folder that still can't be removed stays in the temporary folder.
            for attempt in 0..5 {
                if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                    break;
                }
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }

    /// `path` as a `file://` URL, which `-env:UserInstallation` takes.
    pub(super) fn file_url(path: &Path) -> String {
        let path = path.to_string_lossy().replace('\\', "/");
        let mut url = String::from("file://");
        // A Windows path (`C:/…`) needs the third slash a Unix path already starts with.
        if !path.starts_with('/') {
            url.push('/');
        }
        for b in path.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
                url.push(char::from(b));
            } else {
                url.push_str(&format!("%{b:02X}"));
            }
        }
        url
    }

    pub(super) enum Run {
        /// How it ended, and the id it had, which is also its process group's on Unix.
        Exited(ExitStatus, u32),
        TimedOut,
        /// The watched folder grew past its limit while the command ran.
        TooLarge,
        Cancelled,
    }

    /// The bytes in the files directly inside `dir` (LibreOffice writes its one output there).
    /// Anything unreadable counts as nothing, and the sum saturates. Each size is read from the
    /// file itself: on Windows a directory listing keeps the old size while a process still
    /// has the file open for writing.
    pub(super) fn folder_size(dir: &Path) -> u64 {
        let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
        entries
            .flatten()
            .filter_map(|entry| std::fs::symlink_metadata(entry.path()).ok())
            .filter(|meta| meta.is_file())
            .fold(0u64, |sum, meta| sum.saturating_add(meta.len()))
    }

    /// Run `command` to completion, killing it and every process it started once `timeout`
    /// passes, or once the files in `watch`'s folder add up to more than its limit (so a
    /// document that converts to an enormous PDF can't fill the disk before it is checked).
    /// `soffice` hands the conversion to its own child, `soffice.bin`, which would
    /// otherwise outlive the kill, holding the profile folder and its memory.
    pub(super) fn run_limited(
        mut command: Command,
        timeout: Duration,
        watch: Option<(&Path, u64)>,
        cancelled: &dyn Fn() -> bool,
    ) -> std::io::Result<Run> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own process group, so the whole group can be stopped together.
            command.process_group(0);
        }
        let mut child = command.spawn()?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(Run::Exited(status, child.id())),
                Ok(None) => {}
                Err(error) => {
                    kill_tree(&mut child);
                    return Err(error);
                }
            }
            if watch.is_some_and(|(dir, limit)| folder_size(dir) > limit) {
                kill_tree(&mut child);
                return Ok(Run::TooLarge);
            }
            if start.elapsed() >= timeout {
                kill_tree(&mut child);
                return Ok(Run::TimedOut);
            }
            if cancelled() {
                kill_tree(&mut child);
                return Ok(Run::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub(super) fn run_captured(
        mut command: Command,
        input: &str,
        timeout: Duration,
        max_output: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> std::io::Result<Captured> {
        let work = WorkDir::new()?;
        // The input sits outside the output folder, whose size is limited, and outside the folder
        // the program runs in.
        let (run, out, stdin) = (work.0.join("run"), work.0.join("out"), work.0.join("input"));
        std::fs::create_dir(&run)?;
        std::fs::create_dir(&out)?;
        std::fs::write(&stdin, input)?;
        let (stdout, stderr) = (out.join("stdout"), out.join("stderr"));
        command.current_dir(&run).stdin(std::fs::File::open(&stdin)?).stdout(std::fs::File::create(&stdout)?).stderr(std::fs::File::create(&stderr)?);
        // The program's own folder comes first: a script beside its interpreter (`node`) finds it there,
        // which the short `PATH` of an app started from the Dock doesn't name.
        let own = Path::new(command.get_program()).parent().filter(|dir| dir.is_absolute()).map(Path::to_path_buf);
        let path = child_path(std::env::var_os("PATH")).unwrap_or_default();
        match child_path(std::env::join_paths(own.into_iter().chain(std::env::split_paths(&path))).ok()) {
            Some(path) => command.env("PATH", path),
            None => command.env_remove("PATH"),
        };
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console window flashes up.
            command.creation_flags(0x0800_0000);
        }
        let status = match run_limited(command, timeout, Some((&out, max_output)), cancelled)? {
            Run::Exited(status, id) => {
                // What it left running would outlive the limits above and the folder it runs in.
                // shortcut: Unix only; on Windows this needs a job object, once a translator there leaves something behind.
                kill_group(id);
                status
            }
            Run::TimedOut => return Ok(Captured::TimedOut),
            Run::Cancelled => return Ok(Captured::Cancelled),
            Run::TooLarge => return Ok(Captured::TooLarge),
        };
        // A last burst can pass the limit between two looks at the folder.
        if folder_size(&out) > max_output {
            return Ok(Captured::TooLarge);
        }
        let text = |path: &Path| std::fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        Ok(Captured::Ended { success: status.success(), stdout: text(&stdout)?, stderr: text(&stderr)? })
    }

    /// Windows' own `taskkill`, not one the PATH or the working folder holds: under `SystemRoot`
    /// when that is a full path. Otherwise (unset, or relative, which would name a folder under
    /// wherever the process runs) the bare name, which `Command` looks up in the program's own
    /// folder and the system folder before the PATH.
    #[cfg(windows)]
    pub(super) fn taskkill(system_root: Option<OsString>) -> PathBuf {
        match system_root.map(PathBuf::from) {
            Some(root) if root.is_absolute() => root.join("System32").join("taskkill.exe"),
            _ => PathBuf::from("taskkill.exe"),
        }
    }

    /// Kill what is left of the process group [`run_limited`] made for the child with this id.
    fn kill_group(id: u32) {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            // The group `process_group(0)` made has the child's id.
            if let Some(group) = i32::try_from(id).ok().and_then(Pid::from_raw) {
                let _ = kill_process_group(group, Signal::KILL);
            }
        }
        #[cfg(not(unix))]
        let _ = id;
    }

    /// Kill `child` and every process it started, then reap it.
    fn kill_tree(child: &mut Child) {
        kill_group(child.id());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // `/T` walks the tree from the child's id, so it runs while the child is still alive.
            let _ = Command::new(taskkill(std::env::var_os("SystemRoot")))
                .args(["/T", "/F", "/PID", &child.id().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                // CREATE_NO_WINDOW, as for LibreOffice itself.
                .creation_flags(0x0800_0000)
                .status();
        }
        // The child itself, if the tree kill couldn't reach it.
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Convert with the LibreOffice at `program`, giving up after `timeout`.
    pub(super) fn convert_with(program: &Path, name: &str, bytes: &[u8], timeout: Duration) -> Result<Vec<u8>, CreateError> {
        convert_capped(program, name, bytes, timeout, MAX_PDF)
    }

    /// [`convert_with`] with the converted PDF's size limit given: the output folder is watched
    /// while LibreOffice runs, and the finished file is checked again.
    pub(super) fn convert_capped(program: &Path, name: &str, bytes: &[u8], timeout: Duration, max_pdf: u64) -> Result<Vec<u8>, CreateError> {
        let too_large = || format!("the converted PDF is larger than {} MB", max_pdf / (1024 * 1024));
        let failed = |why: String| CreateError::Office(format!("{name}: {why}"));
        let ext = office_extension(name).ok_or_else(|| failed("this isn't a Word, Excel or PowerPoint file".into()))?;
        let work = WorkDir::new().map_err(|e| failed(format!("couldn't make a temporary folder: {e}")))?;
        // A fixed input name: the document's own name never reaches LibreOffice's command line.
        let input = work.0.join(format!("document.{ext}"));
        let profile = work.0.join("profile");
        let out = work.0.join("out");
        let prepared = std::fs::write(&input, bytes)
            .and_then(|()| std::fs::create_dir_all(profile.join("user")))
            .and_then(|()| std::fs::write(profile.join("user").join("registrymodifications.xcu"), PROFILE_SETTINGS))
            .and_then(|()| std::fs::create_dir(&out));
        prepared.map_err(|e| failed(format!("couldn't prepare the conversion: {e}")))?;

        let mut command = Command::new(program);
        // Run in the private folder, not the caller's: LibreOffice's launcher is a script that runs
        // bare commands (`dirname`, `basename`), which a relative `PATH` entry would otherwise find
        // in the caller's folder. Relative `PATH` entries are dropped too: from the work folder,
        // `..` names the temporary folder it sits in.
        command.current_dir(&work.0);
        match child_path(std::env::var_os("PATH")) {
            Some(path) => command.env("PATH", path),
            None => command.env_remove("PATH"),
        };
        command
            .arg(format!("-env:UserInstallation={}", file_url(&profile)))
            .args(["--headless", "--invisible", "--nologo", "--norestore", "--nodefault", "--nolockcheck", "--convert-to", "pdf", "--outdir"])
            .arg(&out)
            .arg(&input)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console window flashes up during the conversion.
            command.creation_flags(0x0800_0000);
        }
        let status = match run_limited(command, timeout, Some((&out, max_pdf)), &|| false) {
            Ok(Run::Exited(status, _)) => status,
            Ok(Run::TooLarge) => return Err(failed(format!("{}; LibreOffice was stopped", too_large()))),
            Ok(Run::Cancelled) => return Err(failed("the conversion was cancelled".into())),
            Ok(Run::TimedOut) => return Err(failed(format!("LibreOffice took longer than {} seconds and was stopped", timeout.as_secs()))),
            Err(e) => return Err(failed(format!("couldn't start LibreOffice ({}): {e}", program.display()))),
        };
        let pdf = out.join("document.pdf");
        let size = match std::fs::metadata(&pdf) {
            Ok(meta) => meta.len(),
            Err(_) if !status.success() => return Err(failed(format!("LibreOffice couldn't convert it ({status})"))),
            Err(_) => return Err(failed("LibreOffice didn't produce a PDF; the file may be damaged or password-protected".into())),
        };
        if size > max_pdf {
            return Err(failed(too_large()));
        }
        let bytes = std::fs::read(&pdf).map_err(|e| failed(format!("couldn't read the converted PDF: {e}")))?;
        if !bytes.starts_with(b"%PDF-") {
            return Err(failed("LibreOffice's output isn't a PDF".into()));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCX_HEAD: &[u8] = b"PK\x03\x04\x14\x00\x06\x00";

    #[test]
    fn office_files_are_recognised_by_extension_and_signature() {
        assert!(is_office("Report.docx", DOCX_HEAD));
        assert!(is_office("SHEET.XLSX", DOCX_HEAD));
        assert!(is_office("deck.odp", DOCX_HEAD));
        assert!(is_office("old.doc", OLE));
        assert!(is_office("old.ppt", &[OLE, b"rest"].concat()));
        assert!(is_office("letter.rtf", b"{\\rtf1\\ansi"));
        // Word saves RTF under .doc too.
        assert!(is_office("letter.doc", b"{\\rtf1\\ansi"));
    }

    #[test]
    fn other_files_are_not_office_documents() {
        // The right signature with another extension, or an Office name with other bytes.
        assert!(!is_office("archive.zip", DOCX_HEAD));
        assert!(!is_office("Report.docx", b"%PDF-1.7"));
        assert!(!is_office("Report.docx", b"plain text"));
        assert!(!is_office("Report.docx", b""));
        assert!(!is_office("docx", DOCX_HEAD));
        assert!(!is_office("", DOCX_HEAD));
        // A multi-byte name never splits a character.
        assert!(!is_office("résumé.dócx", DOCX_HEAD));
        assert!(is_office("résumé.docx", DOCX_HEAD));
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod native {
        use super::super::Captured;
        use super::super::native::*;
        use super::DOCX_HEAD;
        use std::ffi::OsString;
        use std::path::{Path, PathBuf};
        use std::time::Duration;

        /// The temporary folder by its full path, as the fixtures below need, even when `TMPDIR`
        /// is relative.
        fn temp() -> PathBuf {
            std::path::absolute(std::env::temp_dir()).unwrap()
        }

        #[test]
        fn file_urls_escape_spaces_and_keep_drive_letters() {
            assert_eq!(file_url(Path::new("/tmp/a b/profile")), "file:///tmp/a%20b/profile");
            assert_eq!(file_url(Path::new(r"C:\Users\Jo Ann\profile")), "file:///C:/Users/Jo%20Ann/profile");
            assert_eq!(file_url(Path::new("/tmp/é")), "file:///tmp/%C3%A9");
        }

        #[test]
        fn the_override_comes_first_then_the_path_then_the_defaults() {
            let base = temp();
            let (first, second, custom) = (base.join("first"), base.join("second"), base.join("custom").join("soffice"));
            let default = base.join("default").join("soffice");
            let path = std::env::join_paths([first.as_path(), second.as_path()]).unwrap();
            let found = candidates(Some(custom.clone().into_os_string()), Some(path), vec![default.clone()]);
            assert_eq!(found.first(), Some(&custom));
            assert!(found.get(1).is_some_and(|p| p.starts_with(&first)));
            assert_eq!(found.last(), Some(&default));
            // An empty override is no override.
            assert_eq!(candidates(Some(OsString::new()), None, Vec::new()), Vec::<PathBuf>::new());
        }

        #[test]
        fn relative_path_entries_and_a_relative_override_are_ignored() {
            let abs = temp().join("bin");
            let path = std::env::join_paths([Path::new("."), Path::new("planted"), abs.as_path()]).unwrap();
            let found = candidates(Some(OsString::from("./soffice")), Some(path), Vec::new());
            assert!(!found.is_empty() && found.iter().all(|p| p.is_absolute()), "{found:?}");
            assert!(found.iter().all(|p| p.starts_with(&abs)), "{found:?}");
        }

        #[test]
        fn a_relative_override_is_an_error_that_names_the_fix() {
            use std::ffi::OsStr;
            let Err(crate::CreateError::Office(msg)) = check_override("a.docx", Some(OsStr::new("./soffice"))) else {
                panic!("a relative override must be refused");
            };
            assert!(msg.contains("PDFCRAFT_SOFFICE") && msg.contains("isn't a full path") && msg.contains(EXAMPLE), "{msg}");
            // A quoted value, as `setx` habits give, is told to drop the quotes.
            let quoted = format!("\"{EXAMPLE}\"");
            let Err(crate::CreateError::Office(msg)) = check_override("a.docx", Some(OsStr::new(&quoted))) else {
                panic!("a quoted override must be refused");
            };
            assert!(msg.contains("without quotes"), "{msg}");
            // On Windows, a path from the root folder without its drive is told to start at the drive.
            #[cfg(windows)]
            {
                let Err(crate::CreateError::Office(msg)) =
                    check_override("a.docx", Some(OsStr::new(r"\Program Files\LibreOffice\program\soffice.exe")))
                else {
                    panic!("a path without its drive must be refused");
                };
                assert!(msg.contains("drive letter") && msg.contains(r"C:\"), "{msg}");
            }
            assert!(check_override("a.docx", Some(temp().as_os_str())).is_ok());
            assert!(check_override("a.docx", Some(OsStr::new(""))).is_ok());
            assert!(check_override("a.docx", None).is_ok());
        }

        /// LibreOffice runs with only the absolute `PATH` entries, in their order: from its work
        /// folder a relative one (`..`) would name the shared temporary folder around it.
        #[test]
        fn the_converter_gets_only_the_absolute_path_entries() {
            let (one, two) = (temp().join("one"), temp().join("two"));
            let path = std::env::join_paths([Path::new(".."), one.as_path(), Path::new("bin"), two.as_path(), Path::new("")]).unwrap();
            let kept: Vec<PathBuf> = std::env::split_paths(&child_path(Some(path)).unwrap()).collect();
            assert_eq!(kept, vec![one, two]);
            assert_eq!(child_path(Some(std::env::join_paths([Path::new(".."), Path::new("bin")]).unwrap())), None, "nothing absolute: no PATH");
            assert_eq!(child_path(None), None);
        }

        #[test]
        fn default_locations_read_only_the_given_environment() {
            let found = default_locations(&|_| None);
            assert!(found.iter().all(|p| p.is_absolute()), "{found:?}");
        }

        /// A default built from an environment variable (`ProgramFiles`, `HOME`) is held to the
        /// same rule as the override and `PATH`: a relative value is skipped, an absolute one used.
        #[test]
        fn defaults_from_a_relative_environment_value_are_skipped() {
            let relative = default_locations(&|_| Some(OsString::from("planted")));
            assert!(relative.iter().all(|p| p.is_absolute()), "{relative:?}");
            let base = temp();
            let absolute = default_locations(&|_| Some(base.clone().into_os_string()));
            assert!(absolute.len() >= relative.len(), "an absolute value gives no fewer places: {absolute:?} vs {relative:?}");
            #[cfg(any(windows, target_os = "macos"))]
            assert!(absolute.iter().any(|p| p.starts_with(&base)), "an absolute value is used: {absolute:?}");
        }

        /// Each setting the fresh profile makes, as (path, property, value).
        fn profile_settings() -> Vec<(&'static str, &'static str, &'static str)> {
            let between = |s: &'static str, start: &str, end: &str| s.split_once(start).and_then(|(_, rest)| rest.split_once(end)).map(|(v, _)| v);
            PROFILE_SETTINGS
                .split("<item ")
                .skip(1)
                .filter_map(|item| {
                    Some((between(item, "oor:path=\"", "\"")?, between(item, "oor:name=\"", "\"")?, between(item, "<value>", "</value>")?))
                })
                .collect()
        }

        #[test]
        fn the_profile_turns_off_macros_and_never_updates_links() {
            let settings = profile_settings();
            let scripting = "/org.openoffice.Office.Common/Security/Scripting";
            assert!(settings.contains(&(scripting, "DisableMacrosExecution", "true")), "{settings:?}");
            assert!(settings.contains(&(scripting, "MacroSecurityLevel", "3")), "{settings:?}");
            assert!(settings.contains(&(scripting, "BlockUntrustedRefererLinks", "true")), "{settings:?}");
            // "Never" is 2 for Writer but 1 for Calc (Writer.xcs and Calc.xcs); Writer's 1 is
            // its default, "On request".
            assert!(settings.contains(&("/org.openoffice.Office.Writer/Content/Update", "Link", "2")), "{settings:?}");
            assert!(settings.contains(&("/org.openoffice.Office.Calc/Content/Update", "Link", "1")), "{settings:?}");
            assert_eq!(settings.len(), 5, "{settings:?}");
        }

        #[test]
        fn a_missing_converter_is_an_error_not_a_crash() {
            let missing = std::env::temp_dir().join("pdfcraft-no-such-soffice").join("soffice");
            let error = convert_with(&missing, "Report.docx", DOCX_HEAD, Duration::from_secs(5)).unwrap_err();
            assert!(error.to_string().contains("couldn't start LibreOffice"), "{error}");
        }

        #[test]
        fn a_converter_that_makes_no_pdf_is_reported() {
            // This test binary stands in for LibreOffice: it rejects the arguments and exits
            // without writing anything.
            let program = std::env::current_exe().unwrap();
            let error = convert_with(&program, "Report.docx", DOCX_HEAD, Duration::from_secs(60)).unwrap_err();
            assert!(error.to_string().contains("LibreOffice"), "{error}");
        }

        /// The converter runs in its private folder, not the caller's, so the bare commands
        /// LibreOffice's launcher script runs aren't found there through a relative `PATH` entry.
        /// The stand-in writes its PDF by a path relative to where it runs.
        #[test]
        fn the_converter_runs_in_its_private_folder() {
            let dir = WorkDir::new().unwrap();
            #[cfg(windows)]
            let program = {
                let program = dir.0.join("soffice.cmd");
                std::fs::write(&program, "@echo %%PDF-1.7 from the work folder> out\\document.pdf\r\n").unwrap();
                program
            };
            #[cfg(unix)]
            let program = {
                use std::os::unix::fs::PermissionsExt;
                let program = dir.0.join("soffice");
                std::fs::write(&program, "#!/bin/sh\nprintf '%%PDF-1.7 from the work folder' > out/document.pdf\n").unwrap();
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
                program
            };
            let pdf = convert_with(&program, "Report.docx", DOCX_HEAD, Duration::from_secs(60));
            assert!(pdf.as_ref().is_ok_and(|pdf| pdf.starts_with(b"%PDF-")), "{pdf:?}");
        }

        /// `taskkill` is taken from `SystemRoot` only when that is a full path: a relative one
        /// would name a folder under wherever the process runs.
        #[cfg(windows)]
        #[test]
        fn taskkill_comes_from_a_full_system_root_only() {
            let full = taskkill(Some(OsString::from(r"C:\Windows")));
            assert!(full.is_absolute() && full.starts_with(r"C:\Windows"), "{full:?}");
            for root in [Some("."), Some(r"Windows"), Some(r"\Windows"), Some(""), None] {
                let path = taskkill(root.map(OsString::from));
                assert_eq!(path.components().count(), 1, "{root:?} gives a bare name to look up, not a path: {path:?}");
            }
        }

        #[test]
        fn a_converter_that_hangs_is_stopped() {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args(["--ignored", "--exact", "office::tests::native::sleeps_for_a_minute", "--nocapture"]);
            command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            let started = std::time::Instant::now();
            assert!(matches!(run_limited(command, Duration::from_millis(500), None, &|| false), Ok(Run::TimedOut)));
            assert!(started.elapsed() < Duration::from_secs(30));
        }

        /// What a program reads and writes goes through files in a private folder, and a cancelled
        /// run stops at once.
        #[cfg(unix)]
        #[test]
        fn captured_programs_read_their_input_and_stop_when_asked() {
            let sh = |script: &str| {
                let mut command = std::process::Command::new("/bin/sh");
                command.args(["-c", script]);
                command
            };
            let long = Duration::from_secs(30);
            match run_captured(sh("cat; echo oops >&2; exit 3"), "নদী", long, 1000, &|| false).unwrap() {
                Captured::Ended { success, stdout, stderr } => assert_eq!((success, stdout.as_str(), stderr.trim()), (false, "নদী", "oops")),
                other => panic!("{other:?}"),
            }
            assert!(matches!(run_captured(sh("head -c 5000 /dev/zero"), "", long, 1000, &|| false), Ok(Captured::TooLarge)));
            let started = std::time::Instant::now();
            assert!(matches!(run_captured(sh("sleep 60"), "", long, 1000, &|| true), Ok(Captured::Cancelled)));
            assert!(started.elapsed() < long);
        }

        #[cfg(unix)]
        #[test]
        fn what_a_captured_program_leaves_running_is_stopped() {
            let work = WorkDir::new().unwrap();
            let marker = work.0.join("marker");
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", "(sleep 1; echo late > \"$0\") & echo early"]).arg(&marker);
            let done = run_captured(command, "", Duration::from_secs(30), 1000, &|| false).unwrap();
            assert!(matches!(done, Captured::Ended { success: true, stdout, .. } if stdout.trim() == "early"));
            std::thread::sleep(Duration::from_secs(2));
            assert!(!marker.exists(), "it went on after the program ended");
        }

        /// The stand-in for a LibreOffice that never finishes (run only by the test above).
        #[test]
        #[ignore]
        fn sleeps_for_a_minute() {
            std::thread::sleep(Duration::from_secs(60));
        }

        /// Where the stand-ins below write their heartbeat.
        const HEARTBEAT: &str = "PDFCRAFT_TEST_OFFICE_HEARTBEAT";

        /// This test binary run as one of its own ignored tests, with the heartbeat file set.
        fn stand_in(test: &str, heartbeat: &Path) -> std::process::Command {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args(["--ignored", "--exact", test, "--nocapture"]).env(HEARTBEAT, heartbeat);
            command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            command
        }

        /// `soffice` starts `soffice.bin` as its own child: a timeout must stop both, or the
        /// child keeps running, holding the profile folder.
        #[test]
        fn a_timeout_stops_the_processes_the_converter_started() {
            let work = WorkDir::new().unwrap();
            let heartbeat = work.0.join("heartbeat");
            let parent = stand_in("office::tests::native::starts_a_child_that_keeps_beating", &heartbeat);
            assert!(matches!(run_limited(parent, Duration::from_secs(5), None, &|| false), Ok(Run::TimedOut)));
            let beats = || std::fs::metadata(&heartbeat).map_or(0, |m| m.len());
            // A killed process may take a moment to go.
            std::thread::sleep(Duration::from_millis(300));
            let after_kill = beats();
            assert!(after_kill > 0, "the grandchild started and was beating before the timeout");
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!(beats(), after_kill, "the grandchild was stopped with its parent");
        }

        /// The stand-in for `soffice`: starts [`beats_until_stopped`] and waits (run only by the
        /// test above).
        #[test]
        #[ignore]
        fn starts_a_child_that_keeps_beating() {
            let Some(heartbeat) = std::env::var_os(HEARTBEAT) else { return };
            let mut child = stand_in("office::tests::native::beats_until_stopped", Path::new(&heartbeat)).spawn().unwrap();
            std::thread::sleep(Duration::from_secs(60));
            let _ = child.kill();
            let _ = child.wait();
        }

        /// The stand-in for `soffice.bin`: appends to the heartbeat file every 50 ms for a minute.
        #[test]
        #[ignore]
        fn beats_until_stopped() {
            use std::io::Write;
            let Some(heartbeat) = std::env::var_os(HEARTBEAT) else { return };
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(heartbeat).unwrap();
            for _ in 0..1200 {
                file.write_all(b".").unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        /// Where the stand-in below writes.
        const FILL_DIR: &str = "PDFCRAFT_TEST_OFFICE_FILL_DIR";

        /// A converter that writes without end is stopped as soon as its output passes the
        /// limit, not after it has run out its time.
        #[test]
        fn a_converter_whose_output_grows_past_the_limit_is_stopped() {
            let work = WorkDir::new().unwrap();
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args(["--ignored", "--exact", "office::tests::native::writes_without_end", "--nocapture"]).env(FILL_DIR, &work.0);
            command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            let limit = 256 * 1024;
            let started = std::time::Instant::now();
            let run = run_limited(command, Duration::from_secs(60), Some((&work.0, limit)), &|| false);
            assert!(matches!(run, Ok(Run::TooLarge)), "stopped for size, not for time");
            assert!(started.elapsed() < Duration::from_secs(30), "stopped long before the timeout");
            // A killed process may take a moment to go; after that nothing is written.
            std::thread::sleep(Duration::from_millis(300));
            let after_kill = folder_size(&work.0);
            assert!(after_kill > limit, "the stand-in had written past the limit");
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!(folder_size(&work.0), after_kill, "the converter was stopped");
        }

        /// The stand-in for a LibreOffice that fills the disk: 64 KiB every 10 ms for a minute
        /// (run only by the test above).
        #[test]
        #[ignore]
        fn writes_without_end() {
            use std::io::Write;
            let Some(dir) = std::env::var_os(FILL_DIR) else { return };
            let mut file = std::fs::File::create(Path::new(&dir).join("document.pdf")).unwrap();
            let chunk = vec![0u8; 64 * 1024];
            for _ in 0..6000 {
                file.write_all(&chunk).unwrap();
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        #[test]
        fn a_folder_that_cannot_be_read_counts_as_empty() {
            assert_eq!(folder_size(&std::env::temp_dir().join("pdfcraft-no-such-folder")), 0);
        }

        /// The temporary folder holds a confidential document and its PDF: on Unix only the owner
        /// may enter it.
        #[cfg(unix)]
        #[test]
        fn the_temporary_folder_is_private_to_its_owner() {
            use std::os::unix::fs::PermissionsExt;
            let work = WorkDir::new().unwrap();
            let mode = std::fs::metadata(&work.0).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{mode:o}");
        }

        #[test]
        fn temporary_folders_are_removed_with_their_contents() {
            let work = WorkDir::new().unwrap();
            let other = WorkDir::new().unwrap();
            assert_ne!(work.0, other.0);
            let dir = work.0.clone();
            std::fs::create_dir_all(dir.join("profile").join("user")).unwrap();
            std::fs::write(dir.join("document.docx"), DOCX_HEAD).unwrap();
            drop(work);
            assert!(!dir.exists());
        }

        /// A relative temporary folder (`TMPDIR=tmp`) still gives a work folder named by its full
        /// path: LibreOffice runs inside it, where a relative name for the document, profile and
        /// output would point inside the work folder itself.
        #[test]
        fn a_work_folder_in_a_relative_folder_is_named_by_its_full_path() {
            let work = WorkDir::in_folder(Path::new(".")).unwrap();
            assert!(work.0.is_absolute(), "{:?}", work.0);
            assert!(work.0.is_dir(), "{:?}", work.0);
        }

        /// A real conversion, when LibreOffice is installed (skipped otherwise).
        #[test]
        fn libreoffice_converts_a_document_when_installed() {
            let Some(program) = super::super::libreoffice() else {
                eprintln!("skipped: LibreOffice isn't installed");
                return;
            };
            let rtf = b"{\\rtf1\\ansi{\\fonttbl\\f0\\fswiss Helvetica;}\\f0\\pard Hello from PdfCraft.\\par}";
            let pdf = convert_with(&program, "hello.rtf", rtf, super::super::TIMEOUT).unwrap();
            assert!(pdf.starts_with(b"%PDF-"));
        }
    }
}
