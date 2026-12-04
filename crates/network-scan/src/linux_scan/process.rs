use std::io::{self, Read};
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

fn output(pipe: impl Read) -> Result<Vec<u8>, String> {
    const LIMIT: u64 = 512 * 1024;
    let mut data = Vec::new();
    pipe.take(LIMIT + 1).read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.len() as u64 > LIMIT { Err("SANE returned too much device information.".into()) } else { Ok(data) }
}

fn diagnostic_tail(mut pipe: impl Read) -> Result<Vec<u8>, String> {
    const LIMIT: usize = 8192;
    let mut tail = Vec::with_capacity(LIMIT);
    let mut buf = [0; 4096];
    loop {
        let n = pipe.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(tail);
        }
        let discard = (tail.len() + n).saturating_sub(LIMIT);
        tail.drain(..discard);
        tail.extend_from_slice(&buf[..n]);
    }
}

/// Discovery and option inspection never feed paper. Drain both pipes while waiting for the driver.
pub(super) fn query(args: &[String], cancelled: &impl Fn() -> bool) -> Result<String, String> {
    query_command(command().args(args), cancelled, Duration::from_secs(15))
}

fn query_command(cmd: &mut Command, cancelled: &impl Fn() -> bool, timeout: Duration) -> Result<String, String> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(launch_error)?;
    let stdout = child.stdout.take().ok_or("Could not read SANE device information.")?;
    let stderr = child.stderr.take().ok_or("Could not read SANE diagnostics.")?;
    std::thread::scope(|scope| {
        let out = scope.spawn(|| output(stdout));
        let err = scope.spawn(|| diagnostic_tail(stderr));
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            if cancelled() || Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if cancelled() { "Scanner discovery cancelled.".into() } else { "The Linux scanner driver timed out.".into() });
            }
            std::thread::sleep(Duration::from_millis(35));
        };
        let data = out.join().map_err(|_| "Could not read SANE device information.")??;
        let diagnostics = err.join().map_err(|_| "Could not read SANE diagnostics.")??;
        if !status.success() {
            let reason = String::from_utf8_lossy(&diagnostics);
            return Err(format!(
                "SANE: {}",
                reason.lines().rev().map(str::trim).find(|s| !s.is_empty()).unwrap_or("The driver could not inspect the device.")
            ));
        }
        Ok(String::from_utf8_lossy(&data).into_owned())
    })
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
        assert!(run("exec sleep 10", false, Duration::from_millis(50)).unwrap_err().contains("timed out"));
    }
}
