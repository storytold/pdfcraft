//! One PdfCraft per Windows sign-in or Linux/BSD display: a launch that only names files hands them
//! to the PdfCraft that is already running, where they open as tabs, and exits (#282, #317, #1726).
//!
//! Outlook attachments, Explorer double-clicks and Open With all start `pdfcraft.exe "<file>"`, and
//! a file manager or `xdg-open` starts `pdfcraft <file>` the same way, so until now every file got
//! its own process and window. The first PdfCraft listens on a Unix domain socket. On Windows (10
//! 1803 and later) it is in `%LOCALAPPDATA%\PdfCraft` (a portable copy's too, as
//! `portable-instance-…` and never in its own folder, #889) and is named after the Windows
//! session (`instance-s1.sock` for session 1), so two sign-ins of the same
//! user never open files in each other's windows. On Linux and the BSDs it is in
//! `$XDG_RUNTIME_DIR/pdfcraft` and is named after the display (`instance-wayland-0.sock`), so a
//! launch on another display or seat opens its own window there. Either way it lives in a folder
//! only the user can reach, so other accounts can't create, replace or reach it: nobody else can
//! intercept a launch or open files in this user's window. Inside a Flatpak, `$XDG_RUNTIME_DIR` is
//! the app's own and is shared by every run of it, so the handoff works there too. The exchange is
//! one line each way, a JSON request naming absolute paths and `ok`, and the running app opens the
//! paths exactly as File ▸ Open would. A `--combine` launch (File Explorer's "Combine files in
//! PdfCraft", #585, one launch per selected file) hands them over the same way with
//! `"combine": true`, and the running app adds them to its Combine files tab instead. The list
//! follows the order the launches reach the first instance. Only a single `--combine a b c` fixes
//! that order (the order given); with File Explorer's `MultiSelectModel=Document` each selected file
//! starts its own process and the order in which they arrive is not defined, so a selection from
//! Explorer is not guaranteed to be listed in the order it was selected (the list can be reordered
//! on the tab).
//!
//! Every failure falls back to the old behaviour: a launch that can't hand its files over within
//! a few seconds opens its own window. `--new-window`, any other option, or no files at all also
//! starts a window of its own, as before. macOS keeps its current behaviour (it already routes
//! Finder opens to the running app through Apple events).
//!
//! On Windows the socket comes from `uds_windows`, already in the lockfile through zbus: `std` has
//! no Unix sockets on Windows, and calling Winsock directly would need `unsafe`, which the
//! workspace forbids.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
use std::time::Duration;

#[cfg(all(unix, not(target_os = "macos")))]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

use craft::host::Wake;
use craft::platform::open::{FileIntake, IntakeSender};

/// Longest request read: one line of JSON, far longer than any real list of paths.
#[cfg_attr(not(any(windows, all(unix, not(target_os = "macos")))), allow(dead_code))]
const MAX_REQUEST: u64 = 1 << 20;

/// How long either side waits for the other before giving up.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
const TIMEOUT: Duration = Duration::from_secs(5);

/// What this launch should do.
#[cfg_attr(not(any(windows, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub enum Claim {
    /// The running PdfCraft took the files: exit without a window.
    HandedOff,
    /// This is the first PdfCraft: open a window and accept later launches' files.
    Primary(Server),
    /// Open a window of its own and accept nothing (the behaviour before #282).
    Alone,
}

/// The first PdfCraft's end of the socket. A background thread accepts launches until the
/// process exits and queues their files on an intake; the UI takes the intake through
/// [`Server::connect`]. The intake exists before the window does, so files that a launch hands
/// over at once are kept until the UI takes them.
pub struct Server {
    /// The window's context, set by [`Server::connect`]; a batch that arrives earlier wakes nothing.
    ctx: Arc<OnceLock<egui::Context>>,
    /// Handed out once by [`Server::connect`].
    intake: Mutex<Option<FileIntake>>,
    /// No window will open delivered files any more ([`Server::close`]). Shared with the socket
    /// thread, which holds the lock while it queues a request, so none is queued after `close`.
    closed: Arc<Mutex<bool>>,
}

impl Server {
    /// The server and the sender that feeds its intake, for the socket thread.
    #[cfg_attr(not(any(windows, all(unix, not(target_os = "macos")))), allow(dead_code))]
    fn new() -> (Self, IntakeSender) {
        let ctx: Arc<OnceLock<egui::Context>> = Arc::default();
        let woken = Arc::clone(&ctx);
        let wake = Wake::new(move || {
            if let Some(ctx) = woken.get() {
                ctx.request_repaint();
            }
        });
        let (intake, sender) = FileIntake::new(wake);
        (Self { ctx, intake: Mutex::new(Some(intake)), closed: Arc::default() }, sender)
    }

    /// The intake the UI drains every frame. Files that arrived before the window existed are in
    /// the first batch, and later batches wake `ctx`. The first call hands out the server's own
    /// intake; a second call gets an empty one that nothing feeds, since the files go to the first.
    pub fn connect(&self, ctx: &egui::Context) -> FileIntake {
        // A second `connect` keeps the context of the first, which is the one the window runs on.
        let _ = self.ctx.set(ctx.clone());
        let taken = self.intake.lock().unwrap_or_else(PoisonError::into_inner).take();
        taken.unwrap_or_else(|| FileIntake::new(Wake::none()).0)
    }

    /// Stop taking files: the window failed for good and the process only waits on the error
    /// dialog (`start_failure`) before it exits. Later launches get no `ok`, so they fall back to
    /// a window of their own as for any failed hand-off. Without this, a file double-clicked while
    /// the dialog is up was confirmed and then never opened.
    pub fn close(&self) {
        let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        *closed = true;
        // Still here only when no window ever took it.
        let waiting = self.intake.lock().unwrap_or_else(PoisonError::into_inner).take().map(|intake| intake.take()).unwrap_or_default();
        if !waiting.is_empty() {
            // No paths: the log is attached to bug reports.
            log::warn!("single instance: files from {} hand-over(s) were never opened", waiting.len());
        }
    }
}

/// Queue files from another launch (to open, or to combine) on `sender`, which wakes the UI.
/// Several launches arriving apart are several batches, in the order they arrived, so an Open that
/// follows a Combine is handled after it and comes to the front instead of opening behind the
/// Combine files tab.
#[cfg_attr(not(any(windows, all(unix, not(target_os = "macos")))), allow(dead_code))]
fn deliver(sender: &IntakeSender, paths: Vec<String>, combine: bool) {
    // `open` and `open_for` make each path absolute and sort the batch.
    let paths: Vec<std::path::PathBuf> = paths.into_iter().map(std::path::PathBuf::from).collect();
    if combine {
        // The intake sorts each batch, but takes the batches in the order they came: a single
        // `--combine a b c` keeps the order given when each file is a batch of its own; the UI joins
        // the consecutive combine batches into one list update, one undo step.
        for path in paths {
            sender.open_for(vec![path], "combine");
        }
    } else {
        sender.open(paths);
    }
}

/// The request a launch sends: `{"open":[…]}` (with `"combine":true` for `--combine`) and a
/// newline.
#[cfg_attr(not(any(windows, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub fn request(paths: &[String], combine: bool) -> String {
    let mut value = serde_json::json!({ "open": paths });
    if combine {
        value["combine"] = serde_json::Value::Bool(true);
    }
    let mut line = value.to_string();
    line.push('\n');
    line
}

/// The paths a request names and whether they are for Combine files, or `None` when it isn't a
/// request: anything but one JSON object whose `open` is a non-empty list of non-empty strings
/// (`combine`, when there, must be a boolean).
#[cfg_attr(not(any(windows, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub fn parse_request(line: &str) -> Option<(Vec<String>, bool)> {
    let value: serde_json::Value = serde_json::from_str(line.trim_end()).ok()?;
    let open = value.get("open")?.as_array()?;
    let paths = open.iter().map(|p| p.as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect::<Option<Vec<String>>>()?;
    let combine = match value.get("combine") {
        None => false,
        Some(c) => c.as_bool()?,
    };
    (!paths.is_empty()).then_some((paths, combine))
}

/// File arguments made absolute against this launch's working folder, which the running app
/// doesn't share. A path that can't be made absolute is sent as it is. Of a file named with open
/// parameters (`manual.pdf#nameddest=Intro`, #3425), only the file is made absolute and the
/// parameters are sent as given: as part of the path, `//` and `/./` in a destination name were
/// folded, and on Windows `/` became `\`, `..` took the file name with it and a trailing dot went.
pub fn absolute(paths: &[String]) -> Vec<String> {
    let made = |p: &str| std::path::absolute(p).map_or_else(|_| p.to_string(), |a| a.to_string_lossy().into_owned());
    paths
        .iter()
        .map(|p| match pdfcraft_engine::open_parameters::split(p, |f| std::path::Path::new(f).is_file()) {
            // `file` is what comes before one of `p`'s `#`, so the rest starts at that `#`.
            Some((file, _)) => format!("{}{}", made(&file), p.get(file.len()..).unwrap_or_default()),
            None => made(p),
        })
        .collect()
}

/// Decide what this launch does. `files` are absolute ([`absolute`]); `may_hand_off` is false
/// when the launch asked for anything besides opening (or, with `combine`, combining) files, so
/// it gets its own window.
pub fn claim(files: &[String], may_hand_off: bool, combine: bool, profile_root: Option<&std::path::Path>) -> Claim {
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    {
        match socket_path(profile_root) {
            Some(path) => claim_at(&path, files, may_hand_off, combine),
            None => Claim::Alone,
        }
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    {
        let _ = (files, may_hand_off, combine, profile_root);
        Claim::Alone
    }
}

/// The socket in `%LOCALAPPDATA%\PdfCraft` (beside the crash-recovery folder), or inside the
/// nightly profile's `single-instance` folder when running isolated; none when `%LOCALAPPDATA%` is unset.
#[cfg(windows)]
fn socket_path(profile_root: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let name = socket_name(session_id(), std::env::var("SESSIONNAME").ok().as_deref());
    if let Some(root) = profile_root {
        return Some(root.join("single-instance").join(name));
    }
    // %LOCALAPPDATA% is private to the user's sign-in, so other accounts can't receive this
    // user's file paths or send it files to open. A portable copy uses it too (#889), under its
    // own name so it never hands files to an installed copy (which keeps its settings elsewhere).
    // Never the portable folder itself: it may sit where other accounts can write (`C:\Tools`).
    let name = if pdfcraft_ui_egui::settings::portable_dir().is_some() { format!("portable-{name}") } else { name };
    std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).map(|d| std::path::PathBuf::from(d).join("PdfCraft").join(name))
}

/// The socket in `$XDG_RUNTIME_DIR/pdfcraft`, or inside the nightly profile's `single-instance`
/// folder when running isolated; none when `$XDG_RUNTIME_DIR` is unset.
#[cfg(all(unix, not(target_os = "macos")))]
fn socket_path(profile_root: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let name = display_socket_name(var("WAYLAND_DISPLAY").or_else(|| var("DISPLAY")).as_deref());
    if let Some(root) = profile_root {
        return Some(root.join("single-instance").join(name));
    }
    // The XDG base directory spec makes it the user's own (mode 0700), so the folder inside it is
    // out of other accounts' reach whatever the umask.
    var("XDG_RUNTIME_DIR").map(|d| std::path::PathBuf::from(d).join("pdfcraft").join(name))
}

/// The socket's file name for a display (`WAYLAND_DISPLAY`, else `DISPLAY`): a launch opens its
/// files on the display it was started on, never in a window on another seat, a nested
/// compositor or a remote X display. Letters, digits, `-`, `_` and `.` are kept, and of those the
/// last 32, where an absolute `WAYLAND_DISPLAY` (`/run/user/1000/wayland-1`) differs.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn display_socket_name(display: Option<&str>) -> String {
    let kept: Vec<char> = display.unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
    let display: String = kept.get(kept.len().saturating_sub(32)..).unwrap_or_default().iter().collect();
    if display.is_empty() { "instance.sock".to_string() } else { format!("instance-{display}.sock") }
}

/// The Windows session this process runs in, from its access token: the console, each Remote
/// Desktop sign-in and session 0 (services) each have their own. `None` if Windows won't say.
#[cfg(windows)]
fn session_id() -> Option<u32> {
    use winsafe::{HACCESSTOKEN, TokenInfo, co::TOKEN_INFORMATION_CLASS};
    match HACCESSTOKEN::GetCurrentProcessToken().GetTokenInformation(TOKEN_INFORMATION_CLASS::SessionId) {
        Ok(TokenInfo::SessionId(id)) => Some(*id),
        _ => None,
    }
}

/// The socket's file name for a Windows session. The same user signed in twice (at the console
/// and over Remote Desktop) gets one socket per session, so a file never opens in a window on the
/// other screen. The session is the token's session id (`session`): a launch from Task Scheduler,
/// a service or a remote shell has no `SESSIONNAME` but still runs in a session, so it finds the
/// window of the session it runs in (#3338), and never one in another session (review on #3340).
/// Only if the id can't be read does `SESSIONNAME` (`Console`, `RDP-Tcp#3`…) name it, letters,
/// digits and `-` kept.
#[cfg_attr(not(windows), allow(dead_code))]
fn socket_name(session: Option<u32>, session_name: Option<&str>) -> String {
    if let Some(id) = session {
        return format!("instance-s{id}.sock");
    }
    let name: String = session_name.unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(32).collect();
    if name.is_empty() { "instance.sock".to_string() } else { format!("instance-{name}.sock") }
}

/// Held while a launch finds out whether it is the first, so launches that start together (several
/// files selected in Explorer and opened at once) take turns: the first one is listening before
/// the next one looks. Without it a launch could find the socket bound but not yet listening,
/// fail to clear it ("Access is denied") and open a window of its own. The lock is on a file
/// beside the socket, which is never deleted; the system releases it when the process ends,
/// however it ends. Best effort: without the lock the launch goes on as before.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn election(socket: &std::path::Path) -> Option<std::fs::File> {
    if let Some(dir) = socket.parent()
        && let Err(error) = std::fs::create_dir_all(dir)
    {
        log::warn!("could not create {}: {error}", dir.display());
    }
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(socket.with_extension("lock")).ok()?;
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                log::info!("single instance: no election lock ({e})");
                return None;
            }
        }
    }
}

/// [`claim`] with the socket at `path`.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn claim_at(path: &std::path::Path, files: &[String], may_hand_off: bool, combine: bool) -> Claim {
    // Released when this function returns: by then this launch listens, or has handed over.
    let _election = election(path);
    // Two launches can start together: the one that loses the race to bind hands over to the
    // one that won. A third round is for a socket that vanishes in between.
    for _ in 0..3 {
        match UnixStream::connect(path) {
            Ok(stream) => {
                if !may_hand_off {
                    return Claim::Alone;
                }
                return match hand_off(&stream, files, combine) {
                    Ok(()) => Claim::HandedOff,
                    Err(e) => {
                        log::warn!("couldn't hand the files to the running PdfCraft ({e}); opening a new window");
                        Claim::Alone
                    }
                };
            }
            // Nobody is listening: no socket yet, or one left by a PdfCraft that didn't exit
            // cleanly (connecting to it is refused). Clear it and become the first. Removed
            // without asking `path.exists()` first: on Windows that follows the socket's reparse
            // point, which can fail, and a leftover socket would then block every later start.
            Err(_) => match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                // Another launch has bound the socket and is about to listen: try it again.
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e) => {
                    log::info!("single instance off: can't clear {} ({e})", path.display());
                    return Claim::Alone;
                }
            },
        }
        // A failure to create the folder was already logged by `election`; `bind` reports the rest.
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match UnixListener::bind(path) {
            Ok(listener) => return serve(listener),
            // Another launch bound it first: hand over to that one on the next round.
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            // Older Windows, a path too long for a socket address, a file system without socket
            // support (some network or removable drives): this launch works as before.
            Err(e) => {
                log::info!("single instance off: can't listen at {} ({e})", path.display());
                return Claim::Alone;
            }
        }
    }
    Claim::Alone
}

/// Send `files` over `stream` and wait for the running app's `ok`.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn hand_off(stream: &UnixStream, files: &[String], combine: bool) -> std::io::Result<()> {
    use std::io::{BufRead, Read, Write};
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    // This launch was started by the user (an Explorer double-click, Open With), so Windows lets
    // it set the foreground window; it passes that on before the running app brings its window
    // forward, which then needs no simulated Left Alt press (#10340). The reply is a bare `ok`,
    // so this launch can't learn the running app's process: the right goes to any process, until
    // the next input or foreground change, as when this launch would raise a window of its own.
    #[cfg(windows)]
    if let Err(e) = winsafe::AllowSetForegroundWindow(None) {
        log::debug!("couldn't pass on the foreground to the running PdfCraft ({e})");
    }
    let mut writer = stream;
    writer.write_all(request(files, combine).as_bytes())?;
    let mut reply = String::new();
    std::io::BufReader::new(stream.take(16)).read_line(&mut reply)?;
    if reply == "ok\n" { Ok(()) } else { Err(std::io::Error::other("the running PdfCraft didn't confirm")) }
}

/// Accept launches on a background thread for as long as the process runs.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn serve(listener: UnixListener) -> Claim {
    let (server, sender) = Server::new();
    let closed = Arc::clone(&server.closed);
    let started = std::thread::Builder::new().name("single-instance".into()).spawn(move || {
        for stream in listener.incoming() {
            let result = stream.and_then(|s| receive(&s, &sender, &closed));
            if let Err(e) = result {
                log::warn!("single instance: a launch's request failed ({e})");
                // Don't spin if accepting keeps failing.
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
    match started {
        Ok(_) => Claim::Primary(server),
        Err(e) => {
            log::warn!("single instance off: no listener thread ({e})");
            Claim::Alone
        }
    }
}

/// Read one launch's request, queue its files and confirm.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn receive(stream: &UnixStream, sender: &IntakeSender, closed: &Mutex<bool>) -> std::io::Result<()> {
    use std::io::{BufRead, Read, Write};
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut line = String::new();
    std::io::BufReader::new(stream.take(MAX_REQUEST)).read_line(&mut line)?;
    // A launch that wanted its own window only checked that this one is running.
    if line.is_empty() {
        return Ok(());
    }
    let (paths, combine) = parse_request(&line).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "not an open request"))?;
    {
        let closed = closed.lock().unwrap_or_else(PoisonError::into_inner);
        if *closed {
            // Hang up without `ok`, so the launch opens its own window.
            return Ok(());
        }
        deliver(sender, paths, combine);
    }
    let mut writer = stream;
    writer.write_all(b"ok\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    use craft::platform::open::Intake;

    #[test]
    fn a_request_names_the_paths_and_round_trips() {
        let paths = vec![r"C:\Users\me\Documents\Quote.pdf".to_string(), r"D:\Scans\Plan „A“ 1.pdf".to_string()];
        let line = request(&paths, false);
        assert!(line.ends_with('\n') && !line.trim_end().contains('\n'), "one line");
        assert_eq!(parse_request(&line), Some((paths.clone(), false)));
        assert!(!line.contains("combine"), "an open request says nothing about combining");
        let line = request(&paths, true);
        assert_eq!(parse_request(&line), Some((paths, true)), "a --combine launch's request");
    }

    #[test]
    fn anything_but_a_list_of_paths_is_refused() {
        for line in [
            "",
            "ok\n",
            "{}",
            r#"{"open":[]}"#,
            r#"{"open":[""]}"#,
            r#"{"open":["a.pdf",3]}"#,
            r#"{"open":"a.pdf"}"#,
            "[\"a.pdf\"]",
            r#"{"open":["a.pdf"],"combine":"yes"}"#,
            r#"{"open":["a.pdf"],"combine":1}"#,
        ] {
            assert_eq!(parse_request(line), None, "{line:?}");
        }
        assert_eq!(parse_request(r#"{"open":["a.pdf"],"combine":false}"#), Some((vec!["a.pdf".to_string()], false)));
    }

    #[test]
    fn relative_paths_are_made_absolute_against_this_launch() {
        let out = absolute(&["Quote.pdf".to_string()]);
        assert_eq!(out, vec![std::env::current_dir().unwrap().join("Quote.pdf").to_string_lossy().into_owned()]);
        let already = std::env::current_dir().unwrap().join("x.pdf").to_string_lossy().into_owned();
        assert_eq!(absolute(std::slice::from_ref(&already)), vec![already]);
    }

    /// #3425: the open parameters after a file reach the running app as they were given. Made
    /// absolute with the file, `a//b/./c` became `a/b/c` (`a\b\c` on Windows), and on Windows
    /// `x/../y` lost the file name and `Intro.` its dot.
    #[test]
    fn only_the_file_before_open_parameters_is_made_absolute() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-instance-{}-open-parameters", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (manual, notes) = (dir.join("manual.pdf"), dir.join("notes#2.pdf"));
        std::fs::write(&manual, b"%PDF-1.7").unwrap();
        std::fs::write(&notes, b"%PDF-1.7").unwrap();
        let made = |p: &std::path::Path| std::path::absolute(p).unwrap().to_string_lossy().into_owned();
        for parameters in ["#nameddest=a//b/./c", "#nameddest=x/../y", "#Intro.", "#page=2"] {
            let given = format!("{}{parameters}", manual.to_string_lossy());
            assert_eq!(absolute(&[given]), vec![format!("{}{parameters}", made(&manual))], "{parameters}");
        }
        // A file with `#` in its name is made absolute whole, as before.
        assert_eq!(absolute(&[notes.to_string_lossy().into_owned()]), vec![made(&notes)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_windows_session_gets_its_own_socket_name() {
        // The session id decides: #3338, a launch from Task Scheduler (no SESSIONNAME) in the
        // console's session finds the window opened from Explorer there...
        assert_eq!(socket_name(Some(1), None), socket_name(Some(1), Some("Console")));
        // ...and (review on #3340) one in a Remote Desktop session never reaches the console's.
        assert_ne!(socket_name(Some(2), None), socket_name(Some(1), Some("Console")));
        assert_ne!(socket_name(Some(2), Some("RDP-Tcp#3")), socket_name(Some(3), Some("RDP-Tcp#3")));
        assert_eq!(socket_name(Some(4_000_000_000), None), "instance-s4000000000.sock");
        // Only without an id does SESSIONNAME name it.
        assert_eq!(socket_name(None, Some("Console")), "instance-Console.sock");
        assert_eq!(socket_name(None, Some("RDP-Tcp#3")), "instance-RDP-Tcp3.sock");
        assert_ne!(socket_name(None, Some("RDP-Tcp#3")), socket_name(None, Some("RDP-Tcp#4")));
        assert_eq!(socket_name(None, Some(r"..\x/y:z")), "instance-xyz.sock", "never a path");
        assert_eq!(socket_name(None, None), "instance.sock");
        assert_eq!(socket_name(None, Some("")), "instance.sock");
    }

    #[test]
    fn each_display_gets_its_own_socket_name() {
        assert_eq!(display_socket_name(Some("wayland-0")), "instance-wayland-0.sock");
        assert_eq!(display_socket_name(Some(":0")), "instance-0.sock");
        assert_ne!(display_socket_name(Some(":1.0")), display_socket_name(Some(":10")));
        assert_ne!(display_socket_name(Some("wayland-0")), display_socket_name(Some("wayland-1")));
        // An absolute WAYLAND_DISPLAY keeps the end of its path, where nested compositors differ.
        let nested = display_socket_name(Some("/home/someone/.cache/nested-compositor/run/wayland-1"));
        assert!(nested.ends_with("wayland-1.sock") && !nested.contains('/'), "{nested}");
        assert_eq!(display_socket_name(Some("../../x/y")), "instance-....xy.sock", "never a path");
        assert_eq!(display_socket_name(None), "instance.sock");
        assert_eq!(display_socket_name(Some("")), "instance.sock");
    }

    /// The socket is named by the session the process runs in, which Windows always gives.
    #[cfg(windows)]
    #[test]
    fn this_process_has_a_session_id() {
        let id = super::session_id();
        assert!(id.is_some(), "the access token names the session");
        let name = socket_name(id, None);
        assert!(socket_path(None).is_none_or(|p| p.file_name().is_some_and(|f| f.to_string_lossy().ends_with(&name))), "{name}");
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    fn socket(test: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pdfcraft-instance-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(socket_name(None, None))
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn a_second_launch_hands_its_files_to_the_first() {
        let path = socket("hand-off");
        let Claim::Primary(first) = claim_at(&path, &[], true, false) else { panic!("the first launch listens") };
        let intake = first.connect(&egui::Context::default());
        // Absolute on every platform, so the intake keeps the path as it was sent.
        let file = |name: &str| std::env::temp_dir().join(name);
        let text = |name: &str| file(name).to_string_lossy().into_owned();
        // The reply `ok` is sent after the batch is queued, so it is there once the launch returns.
        assert!(matches!(claim_at(&path, &[text("a.pdf")], true, false), Claim::HandedOff));
        assert_eq!(intake.take(), vec![Intake::Open(vec![file("a.pdf")])]);
        // A --combine launch hands its file over for the Combine files tab (#585).
        assert!(matches!(claim_at(&path, &[text("c.pdf")], true, true), Claim::HandedOff));
        assert_eq!(intake.take(), vec![Intake::OpenFor { paths: vec![file("c.pdf")], action: "combine".to_string() }]);
        // Several files keep the order they were given in, not the intake's sorted order.
        assert!(matches!(claim_at(&path, &[text("d.pdf"), text("c.pdf")], true, true), Claim::HandedOff));
        let combine = |name: &str| Intake::OpenFor { paths: vec![file(name)], action: "combine".to_string() };
        assert_eq!(intake.take(), vec![combine("d.pdf"), combine("c.pdf")]);
        // A launch with options keeps its own window and doesn't take over the socket.
        assert!(matches!(claim_at(&path, &[text("b.pdf")], false, false), Claim::Alone));
        assert!(intake.take().is_empty());
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn once_closed_a_launch_opens_its_own_window_and_its_files_are_not_taken() {
        // The window failed and the error dialog is up: a file double-clicked now must not be
        // confirmed and then lost.
        let path = socket("closed");
        let Claim::Primary(first) = claim_at(&path, &[], true, false) else { panic!("the first launch listens") };
        let intake = first.connect(&egui::Context::default());
        first.close();
        let file = |name: &str| std::env::temp_dir().join(name).to_string_lossy().into_owned();
        assert!(matches!(claim_at(&path, &[file("a.pdf")], true, false), Claim::Alone));
        // A --combine launch (#585) is refused the same way.
        assert!(matches!(claim_at(&path, &[file("c.pdf")], true, true), Claim::Alone));
        assert!(intake.take().is_empty(), "nothing queued for a window that won't open it");
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn launches_started_together_share_one_window() {
        // Several files selected in Explorer or a file manager and opened at once: one process per file.
        let path = socket("together");
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let launches: Vec<_> = (0..8)
            .map(|i| {
                let (path, barrier) = (path.clone(), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    barrier.wait();
                    claim_at(&path, &[format!("C:\\{i}.pdf")], true, false)
                })
            })
            .collect();
        // The first launch's listener lives until every other launch has handed over.
        let claims: Vec<Claim> = launches.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(claims.iter().filter(|c| matches!(c, Claim::Primary(_))).count(), 1, "one window");
        assert_eq!(claims.iter().filter(|c| matches!(c, Claim::HandedOff)).count(), 7, "the rest hand over");
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn a_socket_left_by_a_crashed_instance_is_replaced() {
        let path = socket("stale");
        // Bind and drop: the file stays, nobody listens.
        drop(UnixListener::bind({
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            &path
        }));
        // `symlink_metadata`, not `exists`, which follows the socket's reparse point and can fail.
        assert!(std::fs::symlink_metadata(&path).is_ok(), "the socket file stays behind");
        assert!(matches!(claim_at(&path, &["C:\\a.pdf".into()], true, false), Claim::Primary(_)));
    }

    /// A folder that can't be created is logged once, by `election`; `claim_at`'s own attempt stays quiet.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_folder_that_cannot_be_created_is_logged_once() {
        struct Capture(Mutex<Vec<String>>);
        impl log::Log for Capture {
            fn enabled(&self, _: &log::Metadata) -> bool {
                true
            }
            fn log(&self, record: &log::Record) {
                if record.level() == log::Level::Warn {
                    self.0.lock().unwrap_or_else(PoisonError::into_inner).push(record.args().to_string());
                }
            }
            fn flush(&self) {}
        }
        static CAPTURE: Capture = Capture(Mutex::new(Vec::new()));
        let _ = log::set_logger(&CAPTURE);
        log::set_max_level(log::LevelFilter::Warn);

        // The folder is a dangling symlink: it can't be created, and a socket inside it is "not found",
        // so `claim_at` goes on to its own attempt to create the folder.
        let root = std::env::temp_dir().join(format!("pdfcraft-instance-{}-unwritable", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = root.join("folder");
        std::os::unix::fs::symlink(root.join("missing"), &dir).unwrap();
        let marker = format!("could not create {}", dir.display());
        assert!(matches!(claim_at(&dir.join("instance.sock"), &[], true, false), Claim::Alone));
        let logged = CAPTURE.0.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|m| m.starts_with(&marker)).count();
        assert_eq!(logged, 1, "one warning for the folder");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn nightly_profile_root_isolates_the_single_instance_socket() {
        let root = std::env::temp_dir().join(format!("pdfcraft-si-nightly-{}", std::process::id()));
        let path = socket_path(Some(&root)).unwrap();
        assert_eq!(path.parent(), Some(root.join("single-instance").as_path()));
    }
}
