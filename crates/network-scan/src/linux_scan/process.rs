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

/// Discovery and option inspection never feed paper. Drain both pipes while waiting for the driver.
pub(super) fn query(args: &[String], cancelled: &impl Fn() -> bool) -> Result<String, String> {
    let mut child = command().args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(launch_error)?;
    let stdout = child.stdout.take().ok_or("Could not read SANE device information.")?;
    let stderr = child.stderr.take().ok_or("Could not read SANE diagnostics.")?;
    std::thread::scope(|scope| {
        let out = scope.spawn(|| output(stdout));
        let err = scope.spawn(|| output(stderr));
        let deadline = Instant::now() + Duration::from_secs(15);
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
            return Err(format!("SANE: {}", reason.lines().last().unwrap_or("The driver could not inspect the device.")));
        }
        Ok(String::from_utf8_lossy(&data).into_owned())
    })
}
