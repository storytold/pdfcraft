//! `pdfcraft-cli ui --control PORT`: the CLI reaches the app on the port the user names and
//! sends the token it read from the user's own token file.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::JoinHandle;
use std::time::Duration;

/// A folder for one test, removed when the test ends.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(test: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-ui-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

/// A stand-in for the app's control listener that records everything a client sends and answers
/// each line the way the framework's server does (`id`, `ok`, `result`).
struct Spy {
    port: u16,
    seen: JoinHandle<String>,
}

fn spy(withhold: Option<&'static str>) -> Spy {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut write = stream.try_clone().unwrap();
        let mut seen = String::new();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let id = &request["id"];
            seen.push_str(&line);
            seen.push('\n');
            if withhold.is_some() && request["method"].as_str() == withhold {
                continue;
            }
            if writeln!(write, "{}", serde_json::json!({ "id": id, "ok": true, "result": {} })).is_err() {
                break;
            }
        }
        seen
    });
    Spy { port, seen }
}

impl Spy {
    /// Everything the client sent. Connects once itself, so the listener wakes up when the client
    /// never connected; that connection sends nothing.
    fn received(self) -> String {
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        self.seen.join().unwrap()
    }
}

#[test]
fn a_token_file_of_your_own_reaches_the_app() {
    let dir = scratch("own");
    let spy = spy(None);
    let token_file = dir.join("token");
    let token = craft::automation::security::server_token(None, Some(&token_file)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli"))
        .arg("ui")
        .arg("--control")
        .arg(spy.port.to_string())
        .arg("--control-token-file")
        .arg(&token_file)
        .arg("state")
        .output()
        .unwrap();
    let received = spy.received();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(received.contains(&token) && received.contains("ui.state"), "the listener did not receive the fixture token and state request");
}

#[test]
fn a_window_that_authenticates_but_does_not_answer_honours_the_client_deadline() {
    let dir = scratch("covered");
    let token_file = dir.join("token");
    craft::automation::security::server_token(None, Some(&token_file)).unwrap();
    let spy = spy(Some("ui.state"));
    let out = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli"))
        .args(["ui", "state", "--timeout", "1", "--control", &spy.port.to_string(), "--control-token-file"])
        .arg(token_file)
        .output()
        .unwrap();
    assert!(spy.received().contains("ui.state"));
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no reply within 1 s") && stderr.contains("may still apply"), "{stderr}");
}

#[test]
fn invalid_timeouts_are_reported_before_connecting() {
    for invalid in ["0", "-1", "unknown"] {
        let out = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli")).args(["ui", "--timeout", invalid, "state"]).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--timeout needs a positive whole number"));
    }
}
