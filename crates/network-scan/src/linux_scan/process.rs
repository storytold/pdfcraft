use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::process::{Pid, Signal, kill_process_group};
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) fn command() -> Command {
    let mut c = Command::new("scanimage");
    c.env("LC_ALL", "C").stdin(Stdio::null());
    c
}

pub(super) fn launch_error(err: io::Error) -> String {
    if err.kind() == io::ErrorKind::NotFound {
        "Install scanimage (sane-utils or sane-backends) to use Linux scanner drivers.".into()
    } else {
        format!("Could not start scanimage: {err}")
    }
}

pub(super) fn nonblocking(pipe: &impl std::os::fd::AsFd) -> io::Result<()> {
    Ok(fcntl_setfl(pipe, fcntl_getfl(pipe)? | OFlags::NONBLOCK)?)
}

pub(super) fn chunk(pipe: &mut impl Read, buf: &mut [u8]) -> io::Result<Option<usize>> {
    match pipe.read(buf) {
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(None),
        result => result.map(Some),
    }
}

pub(super) const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

/// Discovery and option inspection never feed paper. Drain both pipes while waiting for the driver.
pub(super) fn query(args: &[String], cancelled: &dyn Fn() -> bool) -> Result<String, String> {
    query_command(command().args(args), cancelled, QUERY_TIMEOUT)
}

fn query_command(cmd: &mut Command, cancelled: &dyn Fn() -> bool, timeout: Duration) -> Result<String, String> {
    let mut child = cmd.process_group(0).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(launch_error)?;
    let group = Pid::from_child(&child);
    let result = (|| {
        let mut stdout = child.stdout.take().ok_or("SANE stdout unavailable.")?;
        let mut stderr = child.stderr.take().ok_or("SANE stderr unavailable.")?;
        nonblocking(&stdout).and_then(|()| nonblocking(&stderr)).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + timeout;
        let (mut data, mut tail) = (Vec::new(), Vec::new());
        let (mut out_done, mut err_done) = (false, false);
        let mut buf = [0u8; 4096];
        loop {
            if cancelled() {
                return Err("Scanner discovery cancelled.".into());
            }
            if Instant::now() >= deadline {
                return Err("The Linux scanner driver timed out.".into());
            }
            let mut advanced = false;
            if !out_done && let Some(n) = chunk(&mut stdout, &mut buf).map_err(|e| e.to_string())? {
                out_done = n == 0;
                advanced = n > 0;
                if data.len() + n > 512 * 1024 {
                    return Err("SANE returned too much device information.".into());
                }
                data.extend_from_slice(&buf[..n]);
            }
            if !err_done && let Some(n) = chunk(&mut stderr, &mut buf).map_err(|e| e.to_string())? {
                err_done = n == 0;
                advanced |= n > 0;
                tail.drain(..(tail.len() + n).saturating_sub(8192));
                tail.extend_from_slice(&buf[..n]);
            }
            if out_done
                && err_done
                && let Some(status) = child.try_wait().map_err(|e| e.to_string())?
            {
                if status.success() {
                    return Ok(String::from_utf8_lossy(&data).into_owned());
                }
                let reason = String::from_utf8_lossy(&tail);
                return Err(format!(
                    "SANE: {}",
                    reason.lines().rev().map(str::trim).find(|s| !s.is_empty()).unwrap_or("The driver could not inspect the device.")
                ));
            }
            if !advanced {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    })();
    if result.is_err() {
        let _ = kill_process_group(group, Signal::KILL);
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(script: &str, stop: bool, timeout: Duration) -> Result<String, String> {
        query_command(Command::new("/bin/sh").args(["-c", script]), &|| stop, timeout)
    }
    #[test]
    fn noisy_stderr_preserves_output_and_the_final_error() {
        let timeout = Duration::from_secs(4);
        assert_eq!(run("head -c 600000 /dev/zero >&2; printf devices", false, timeout).unwrap(), "devices");
        let reason = run("head -c 600000 /dev/zero >&2; printf '\\nfinal driver error\\n\\n' >&2; exit 1", false, timeout).unwrap_err();
        assert_eq!(reason, "SANE: final driver error");
        assert!(run("head -c 600000 /dev/zero", false, timeout).unwrap_err().contains("too much"));
    }
    #[test]
    fn cancellation_and_timeout_reap_the_child_and_its_pipes() {
        assert!(run("exec sleep 10", true, Duration::from_secs(2)).unwrap_err().contains("cancelled"));
        assert!(run("sleep 10 & exit 0", false, Duration::from_millis(100)).unwrap_err().contains("timed out"));
        assert!(run("exec sleep 10", false, Duration::from_millis(50)).unwrap_err().contains("timed out"));
    }
}
