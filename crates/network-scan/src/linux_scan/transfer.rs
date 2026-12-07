use super::process::{chunk, command, launch_error, nonblocking};
use crate::ScanEvent;
use rustix::process::{Pid, Signal, kill_process_group};
use std::fs;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

const PAGE_LIMIT: usize = 512;
const PAGE_BYTES: u64 = 128 * 1024 * 1024;
const JOB_BYTES: u64 = 512 * 1024 * 1024;

pub struct SaneJob {
    pub(super) args: Vec<String>,
    pub(super) feeder: bool,
    pub(super) dpi: u32,
}

pub struct SaneScan {
    pub files: Vec<(String, Vec<u8>)>,
    pub dpi: f64,
    pub warning: Option<String>,
}

impl SaneScan {
    fn warn(&mut self, message: String) {
        self.warning = Some(match self.warning.take() {
            Some(reason) => format!("{reason}. {message}"),
            None => message,
        });
    }
}

#[derive(Default)]
struct Log {
    page: usize,
    percent: Option<u8>,
    completed: usize,
    diagnostic: Option<String>,
    empty: bool,
}

impl Log {
    fn line(&mut self, line: &str, report: &impl Fn(ScanEvent)) {
        let line = line.trim();
        if let Some(page) = line.strip_prefix("Scanning page ").and_then(|s| s.parse::<usize>().ok()) {
            self.page = page;
            self.percent = None;
            report(ScanEvent::SanePage { page, percent: None });
        } else if let Some(value) = line.strip_prefix("Progress:").and_then(|s| s.trim().strip_suffix('%')).and_then(|s| s.parse::<f64>().ok()) {
            if self.page > 0 && (0.0..=100.0).contains(&value) {
                let percent = Some(value.floor() as u8);
                if self.percent != percent {
                    self.percent = percent;
                    report(ScanEvent::SanePage { page: self.page, percent });
                }
            }
        } else if let Some((n, status)) = line.strip_prefix("Scanned page ").and_then(|s| s.split_once(". (scanner status = ")) {
            if let Ok(page) = n.parse::<usize>()
                && page == self.completed + 1
                && matches!(status, "0)" | "5)")
            {
                self.completed = page;
                report(ScanEvent::ImagesScanned(page as u32));
            }
        } else if line.starts_with("scanimage:") {
            if line.to_ascii_lowercase().contains("out of documents") {
                self.empty = true;
            } else if !line.contains("rounded value of") {
                self.diagnostic = Some(line.to_string());
            }
        }
    }
}

// Progress overwrites the terminal line with CR; status records end in LF.
fn progress_bytes(state: &mut Log, line: &mut Vec<u8>, bytes: &[u8], report: &impl Fn(ScanEvent)) {
    for &b in bytes {
        if matches!(b, b'\r' | b'\n') {
            state.line(&String::from_utf8_lossy(line), report);
            line.clear();
        } else if line.len() < 2048 {
            line.push(b);
        }
    }
}

fn too_large(folder: &Path) -> bool {
    let mut size = 0u64;
    fs::read_dir(folder).into_iter().flatten().filter_map(Result::ok).filter_map(|f| f.metadata().ok()).any(|m| {
        size = size.saturating_add(m.len());
        m.len() > PAGE_BYTES || size > JOB_BYTES
    })
}

fn read_page(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.len() as u64 > limit {
        return Err("The scan reached the data limit.".into());
    }
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") || !data.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82") {
        return Err("The Linux scanner driver returned an incomplete page.".into());
    }
    Ok(Some(data))
}

impl SaneJob {
    pub fn acquire(self, cancelled: impl Fn() -> bool, report: impl Fn(ScanEvent) + Sync) -> Result<SaneScan, String> {
        self.acquire_with(command(), cancelled, report)
    }

    fn acquire_with(
        self,
        mut cmd: std::process::Command,
        cancelled: impl Fn() -> bool,
        report: impl Fn(ScanEvent) + Sync,
    ) -> Result<SaneScan, String> {
        if cancelled() {
            return Err("Scan cancelled.".into());
        }
        let folder = tempfile::Builder::new().prefix("pdfcraft-scan-").tempdir().map_err(|e| e.to_string())?;
        let limit = if self.feeder { PAGE_LIMIT } else { 1 };
        let mut child = cmd
            .process_group(0)
            .current_dir(folder.path())
            .args(&self.args)
            .args(["--format=png", "--progress", "--batch=page-%06d.png"])
            .arg(format!("--batch-count={limit}"))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(launch_error)?;
        report(ScanEvent::Scanning);
        let group = Pid::from_child(&child);
        let mut pipe = child.stderr.take().ok_or("Could not read scan progress.")?;
        let mut warning = None;
        let mut log = Log::default();
        let mut line = Vec::new();
        let mut buf = [0; 4096];
        let supervision = (|| -> std::io::Result<_> {
            nonblocking(&pipe)?;
            let mut stopping = None;
            let mut next_check = Instant::now();
            let mut exited = None;
            loop {
                let n = chunk(&mut pipe, &mut buf)?;
                if let Some(n) = n {
                    progress_bytes(&mut log, &mut line, &buf[..n], &report);
                }
                let now = Instant::now();
                if exited.is_none()
                    && let Some(status) = child.try_wait()?
                {
                    exited = Some((status, now));
                    continue; // Drain again after observing exit, including a final short write.
                }
                if let Some((status, at)) = exited {
                    if cancelled() {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Scan cancelled."));
                    }
                    if n == Some(0) {
                        return Ok(status);
                    }
                    if now.duration_since(at) > Duration::from_secs(2) {
                        return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "The scanner progress pipe did not finish."));
                    }
                } else if let Some(sent) = stopping {
                    if now.duration_since(sent) >= Duration::from_secs(2) {
                        let _ = kill_process_group(group, Signal::KILL);
                    }
                } else {
                    if cancelled() {
                        warning = Some("Scan cancelled.".into());
                    } else if now >= next_check {
                        next_check = now + Duration::from_millis(200);
                        if too_large(folder.path()) {
                            warning = Some("The scan reached the data limit.".into());
                        }
                    }
                    if warning.is_some() {
                        let _ = kill_process_group(group, Signal::INT);
                        stopping = Some(now);
                    }
                }
                if n.unwrap_or(0) == 0 {
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
        })();
        log.line(&String::from_utf8_lossy(&line), &report);
        let recover_spool = supervision.is_err();
        let (success, empty) = match supervision {
            Ok(status) => {
                let empty = log.empty || status.code() == Some(7);
                if warning.is_none() && !empty {
                    warning = log.diagnostic.or_else(|| (!status.success()).then(|| format!("The Linux scanner driver stopped ({status}).")));
                }
                (status.success(), empty)
            }
            Err(error) => {
                let _ = kill_process_group(group, Signal::KILL);
                let _ = child.wait();
                warning = Some(error.to_string());
                (false, log.empty)
            }
        };
        let mut result = SaneScan { files: Vec::new(), dpi: f64::from(self.dpi), warning };
        let mut remaining = JOB_BYTES;
        let last = if !recover_spool && (result.warning.is_some() || !success) { log.completed.min(limit) } else { limit };
        for page in 1..=last {
            let name = format!("page-{page:06}.png");
            match read_page(&folder.path().join(&name), remaining.min(PAGE_BYTES)) {
                Ok(Some(data)) => {
                    remaining -= data.len() as u64;
                    result.files.push((name, data));
                }
                Ok(None) if page > log.completed => break,
                Err(e) => {
                    result.warn(e);
                    break;
                }
                Ok(None) => {
                    result.warn("A completed scan page was missing.".into());
                    break;
                }
            }
        }
        if result.files.is_empty() {
            return Err(result.warning.unwrap_or_else(|| {
                if empty { "The document feeder is empty.".into() } else { "The Linux scanner driver returned no pages.".into() }
            }));
        }
        if result.files.len() == PAGE_LIMIT {
            result.warn("The scan reached the page limit.".into());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherited_stderr_drains_after_the_driver_exits() {
        let job = SaneJob { args: vec![], feeder: false, dpi: 300 };
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "(sleep 0.25; echo 'scanimage: feeder fault' >&2) & exit 0"]);
        assert!(job.acquire_with(cmd, || false, |_| {}).err().unwrap().contains("feeder fault"));
    }

    #[test]
    fn cancelling_after_driver_exit_keeps_the_completed_page() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = AtomicBool::new(false);
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            r#"
            printf '\211PNG\r\n\032\n\000\000\000\000IEND\256B\140\202' > page-000001.png
            echo 'Scanned page 1. (scanner status = 0)' >&2
            (while kill -0 "$$" 2>/dev/null; do sleep 0.01; done
             echo 'Scanning page 2' >&2; exec sleep 8) &
        "#,
        ]);
        let job = SaneJob { args: vec![], feeder: true, dpi: 300 };
        let scan = job
            .acquire_with(
                cmd,
                || stop.load(Ordering::Acquire),
                |event| {
                    if matches!(event, ScanEvent::SanePage { page: 2, .. }) {
                        stop.store(true, Ordering::Release);
                    }
                },
            )
            .unwrap();
        assert_eq!(scan.files.len(), 1);
        assert_eq!(scan.files[0].0, "page-000001.png");
        assert_eq!(scan.warning.as_deref(), Some("Scan cancelled."));
    }

    #[test]
    fn progress_is_per_page_and_an_interrupted_page_is_not_complete() {
        let input=b"Scanning page 1\nProgress: 22.7%\rProgress: 100.0%\rScanned page 1. (scanner status = 5)\nScanning page 2\nProgress: 12.4%\rscanimage: sane_read: Operation was canceled\n";
        let events = std::cell::RefCell::new(Vec::new());
        let mut log = Log::default();
        progress_bytes(&mut log, &mut Vec::new(), input, &|event| events.borrow_mut().push(event));
        assert_eq!(log.completed, 1);
        assert!(events.borrow().contains(&ScanEvent::SanePage { page: 2, percent: Some(12) }));
        assert!(log.diagnostic.unwrap().contains("canceled"));
    }
}
