//! `--help`, `-h` and `--version` print and exit without opening a window (#4076), so a script that
//! calls them returns.

use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft");

/// Run the app with `args`, failing if it is still running after 60 s (it opened its window).
fn run<A: AsRef<std::ffi::OsStr>>(args: &[A], stdout: Stdio) -> Output {
    run_with(Command::new(BIN).args(args), stdout)
}

fn run_with(command: &mut Command, stdout: Stdio) -> Output {
    let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    let mut child = command.stdin(Stdio::null()).stdout(stdout).stderr(Stdio::piped()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("pdfcraft {args:?} did not exit: it started the app instead");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn help_prints_usage_and_exits() {
    for flag in ["--help", "-h"] {
        let out = run(&[flag], Stdio::piped());
        assert!(out.status.success(), "{flag}: {:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.starts_with("Usage: pdfcraft [options] [files…]"), "{flag}: {stdout}");
        assert!(stdout.contains("pdfcraft-cli"), "{flag}: points scripts to the CLI: {stdout}");
    }
    // Wherever it is on the command line, and with files named.
    let out = run(&["missing.pdf", "--help"], Stdio::piped());
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("Usage:"));
}

#[test]
fn help_describes_direct_launches_on_this_platform() {
    let out = run(&["--help"], Stdio::piped());
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let option = |flag: &str| text.lines().map(str::trim_start).find(|line| line.starts_with(flag)).unwrap();
    let window = option("--new-window ");
    let combine = option("--combine files… ");
    if cfg!(target_os = "macos") {
        assert!(window.ends_with("open a new window (the default for direct launches on macOS)"), "{window}");
        assert!(combine.ends_with("add the files to the Combine files tab in a new window"), "{combine}");
    } else {
        assert!(window.contains("instead of passing the files to a running PdfCraft"), "{window}");
        assert!(combine.contains("of a running PdfCraft if there is one"), "{combine}");
    }
}

#[test]
fn version_prints_the_version_and_exits() {
    let out = run(&["--version"], Stdio::piped());
    assert!(out.status.success(), "{:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("pdfcraft "), "{}", String::from_utf8_lossy(&out.stdout));
}

/// An argument that isn't UTF-8 (a Latin-1 file name, as a Linux file manager passes it) is skipped
/// with a warning instead of panicking in `std::env::args` (exit 101), and the ones after it keep
/// their place: `--control` gets no value rather than taking `--version` as its file.
#[cfg(unix)]
#[test]
fn an_argument_that_is_not_utf8_is_skipped_not_a_crash() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let latin1 = OsStr::from_bytes(b"caf\xe9.pdf");
    for args in [vec![latin1, OsStr::new("--version")], vec![OsStr::new("--control"), latin1, OsStr::new("--version")]] {
        let out = run(&args, Stdio::piped());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {:?} {stderr}", out.status);
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("pdfcraft "), "{args:?}");
        assert!(stderr.contains("caf\u{FFFD}.pdf") && stderr.contains("not UTF-8"), "{args:?}: says what it skipped: {stderr}");
    }
}

/// A `--control` name that isn't UTF-8 stops the launch with an error, as a control channel that
/// can't be published does: starting without it would leave a script waiting for a file that never
/// comes, and the PDF could be handed to a PdfCraft that is already running.
#[test]
fn a_control_file_name_that_is_not_utf8_stops_the_launch() {
    use std::ffi::{OsStr, OsString};
    // A Latin-1 name on Unix; on Windows an unpaired UTF-16 surrogate, which no UTF-8 string holds.
    #[cfg(unix)]
    let bad: OsString = std::os::unix::ffi::OsStringExt::from_vec(b"caf\xe9.json".to_vec());
    #[cfg(windows)]
    let bad: OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x63, 0x61, 0x66, 0xD800]);
    let out = run(&[OsStr::new("--control"), bad.as_os_str(), OsStr::new("report.pdf")], Stdio::piped());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{:?} {stderr}", out.status);
    assert_ne!(out.status.code(), Some(101), "an error, not a panic: {stderr}");
    assert!(stderr.contains("--control") && stderr.contains("not UTF-8"), "says why: {stderr}");
}

/// An `OPENSSL_ia32cap` that asks for a CPU feature the processor lacks (CPUID leaf 1, EDX bit
/// 10, reserved on every x86) doesn't stop the app (#2916): aws-lc aborted before `main`, with no
/// window and nothing in the log.
// macOS intentionally does not relaunch: Finder delivers files to the original process.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_cpu_override_naming_a_missing_feature_does_not_stop_the_app() {
    let out = run_with(Command::new(BIN).arg("--version").env("OPENSSL_ia32cap", "0x400"), Stdio::piped());
    assert!(out.status.success(), "{:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("pdfcraft "), "{}", String::from_utf8_lossy(&out.stdout));
}

/// A standard output that can't be written (here a full device) ends the run normally: `println!`
/// would panic and exit 101.
#[cfg(target_os = "linux")]
#[test]
fn help_and_version_survive_an_unwritable_stdout() {
    for flag in ["--help", "--version"] {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let out = run(&[flag], Stdio::from(full));
        assert!(out.status.success(), "{flag}: {:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    }
}
