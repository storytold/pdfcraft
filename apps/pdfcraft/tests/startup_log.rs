#![cfg(target_os = "linux")]
//! The logger must reach disk while the real desktop app is running, before it can be closed, and
//! `--control 0` must say on standard error which port the system picked (#9158).
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// The desktop's X11 backend loads `libxkbcommon-x11` at startup and exits when the runtime
/// library is absent (a headless image may install only `libxkbcommon-dev`). That is a
/// precondition of the app, not something this test can exercise, so the test names the reason
/// and returns; where the library is installed every assertion below still runs.
fn xkbcommon_x11_missing() -> Option<String> {
    const LIB: &str = "libxkbcommon-x11.so";
    let in_loader_cache = ["ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"]
        .iter()
        .any(|exe| Command::new(exe).arg("-p").output().is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(LIB)));
    if in_loader_cache {
        return None;
    }
    let mut dirs: Vec<std::path::PathBuf> =
        std::env::var_os("LD_LIBRARY_PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    dirs.extend(
        [
            "/usr/local/lib",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib/arm-linux-gnueabihf",
            "/usr/lib64",
            "/usr/lib",
            "/lib/x86_64-linux-gnu",
            "/lib/aarch64-linux-gnu",
            "/lib/arm-linux-gnueabihf",
            "/lib64",
            "/lib",
        ]
        .iter()
        .map(|dir| std::path::PathBuf::from(*dir)),
    );
    if dirs.iter().any(|dir| dir.join("libxkbcommon-x11.so.0").exists() || dir.join("libxkbcommon-x11.so").exists()) {
        return None;
    }
    Some(format!("{LIB}.0 is not installed, so the app cannot open an X11 window; install libxkbcommon-x11-0 to run this check"))
}

#[test]
fn startup_breadcrumbs_reach_the_portable_log_before_quit() {
    use std::os::unix::fs::PermissionsExt;
    if let Some(reason) = xkbcommon_x11_missing() {
        eprintln!("skipping the desktop startup check: {reason}");
        return;
    }
    let xvfb = Command::new("Xvfb").args(["-displayfd", "1", "-screen", "0", "1024x768x24", "-nolisten", "tcp"]).stdout(Stdio::piped()).spawn();
    let mut display = match xvfb {
        Ok(p) => Running(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::env::var_os("CI").is_none() => {
            eprintln!("Xvfb is needed to exercise desktop startup");
            return;
        }
        Err(e) => panic!("start Xvfb: {e}"),
    };
    let mut number = String::new();
    BufReader::new(display.0.stdout.take().unwrap()).read_line(&mut number).unwrap();
    assert!(!number.trim().is_empty(), "Xvfb did not open a display");

    let root = std::env::temp_dir().join(format!("pdfcraft-startup-log-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let exe = root.join("pdfcraft");
    let bin = env!("CARGO_BIN_EXE_pdfcraft");
    if std::fs::hard_link(bin, &exe).is_err() {
        std::fs::copy(bin, &exe).unwrap();
    }
    std::fs::write(root.join("portable.txt"), []).unwrap();
    let mut secret = [0_u8; 32];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut secret).unwrap();
    let token: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
    let mut app = Running(
        Command::new(exe)
            .args(["--new-window", "--control", "0"])
            .env("PDFCRAFT_CONTROL_TOKEN", &token)
            .env("HOME", &root)
            .env("XDG_RUNTIME_DIR", &root)
            .env("XDG_CONFIG_HOME", &root)
            .env("XDG_DATA_HOME", &root)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("PDFCRAFT_CONFIG_DIR")
            .env("DISPLAY", format!(":{}", number.trim()))
            .env("PDFCRAFT_RENDERER", "gl")
            .env("RUST_LOG", "info")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // The address the app prints once it listens; the rest of standard error is drained so the app
    // never blocks on a full pipe.
    let (addresses, address) = std::sync::mpsc::channel::<SocketAddr>();
    let stderr = app.0.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(addr) = line.strip_prefix("pdfcraft: control server listening on ").and_then(|a| a.parse().ok()) {
                let _ = addresses.send(addr);
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let log = root.join("PdfCraftData/logs/pdfcraft.log");
    let mut listening = None;
    let mut socket = loop {
        listening = listening.or_else(|| address.try_recv().ok());
        if log.exists()
            && std::fs::read_to_string(&log).unwrap_or_default().contains("first UI pass finished")
            && let Some(addr) = listening
            && let Ok(socket) = TcpStream::connect(addr)
        {
            break socket;
        }
        assert!(app.0.try_wait().unwrap().is_none(), "PdfCraft exited during startup");
        assert!(Instant::now() < deadline, "listening on {listening:?}; startup log: {:?}", std::fs::read_to_string(&log));
        std::thread::sleep(Duration::from_millis(100));
    };
    let log = std::fs::read_to_string(log).unwrap();
    let mut rest = log.as_str();
    for stage in [
        "claiming application instance",
        "reading startup preferences",
        "initializing OpenGL",
        "renderer ready, installing fonts and runtime",
        "initializing application and recovery",
        "applying preferences",
        "restoring session and opening requested documents",
        "entering UI event loop",
        "first UI pass finished",
    ] {
        rest = rest.split_once(stage).unwrap_or_else(|| panic!("missing or misordered stage {stage}: {log}")).1;
    }
    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut read = BufReader::new(socket.try_clone().unwrap());
    for (method, params) in [("auth", serde_json::json!({"token":token})), ("ui.quit", serde_json::json!({}))] {
        writeln!(socket, "{}", serde_json::json!({"id":1,"method":method,"params":params})).unwrap();
        let mut reply = String::new();
        read.read_line(&mut reply).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&reply).unwrap()["ok"], true);
    }
    while app.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "PdfCraft did not quit");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(app.0.wait().unwrap().success());
    std::fs::remove_dir_all(root).unwrap();
}
