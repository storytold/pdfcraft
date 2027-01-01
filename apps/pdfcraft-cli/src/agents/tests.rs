#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft::automation::security::{AuthStep, ServerHandshake, generate_token};
use craft::control::agents::{Connection, TOKEN_FILE, WhenAppClosed, write_connection};
use serde_json::{Value, json};

use super::*;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-agents-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A stand-in for the open window: answers the challenge handshake with `token` and then every
/// request with its method and params. Counts the requests it answered.
fn fake_window(token: String) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answered = Arc::new(AtomicUsize::new(0));
    let count = answered.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let (token, count) = (token.clone(), count.clone());
            std::thread::spawn(move || {
                let mut writer = stream.try_clone().unwrap();
                let mut handshake = ServerHandshake::new();
                let mut authenticated = false;
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { return };
                    let reply = if authenticated {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        count.fetch_add(1, Ordering::SeqCst);
                        json!({"id": req["id"], "ok": true, "result": {"method": req["method"], "params": req["params"]}})
                    } else {
                        let (reply, step) = handshake.reply(&line, &token);
                        authenticated = step == AuthStep::Authenticated;
                        if step == AuthStep::Rejected {
                            let _ = writeln!(writer, "{reply}");
                            return;
                        }
                        reply
                    };
                    if writeln!(writer, "{reply}").is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, answered)
}

/// Publishes a window on `port` in `dir` as the app does, with `token` in the token file, which
/// only its owner may read.
fn publish(dir: &Path, port: u16, token: &str) {
    let token_file = dir.join(TOKEN_FILE);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&token_file).unwrap().write_all(token.as_bytes()).unwrap();
    write_connection(dir, &Connection::new(port, token_file, "PdfCraft test")).unwrap();
}

fn sessions(dir: &Path, allowed: fn(bool) -> bool, folder: &Path) -> LiveSessions {
    let mut cfg = LiveConfig::new(dir.to_path_buf());
    cfg.allowed = allowed;
    cfg.default_folder = Some(folder.to_path_buf());
    cfg.when_closed = Some(WhenAppClosed::Headless);
    LiveSessions::new(cfg, Box::new(|roots| Ok(Automation::new().with_automation_roots(roots))))
}

fn json_of(content: Vec<Content>) -> Value {
    content.into_iter().find_map(|c| if let Content::Json(v) = c { Some(v) } else { None }).unwrap()
}

fn tool(s: &mut LiveSessions, name: &str, args: Value) -> Result<Value, String> {
    s.call_extra(name, &args).expect("a tool the router adds").map(json_of)
}

// With the window published and agents allowed, the window tools reach it, and the document
// tools run in a session held to the agent folders.
#[test]
fn allowed_window_takes_the_window_tools_and_documents_stay_in_the_agent_folders() {
    let base = temp("window");
    let (dir, folder, outside) = (base.join("settings"), base.join("agents"), base.join("elsewhere"));
    for d in [&dir, &folder, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    let token = generate_token().unwrap();
    let (port, answered) = fake_window(token.clone());
    publish(&dir, port, &token);
    let mut s = sessions(&dir, |_| true, &folder);

    let reply = tool(&mut s, "ui_open", json!({"path": "x.pdf"})).unwrap();
    assert_eq!(reply["method"], "ui.open", "ui_open went to the window as its control method");
    let reply = tool(&mut s, "control_call", json!({"method": "ui.key", "params": {"key": "A"}})).unwrap();
    assert_eq!((reply["method"].as_str(), reply["params"]["key"].as_str()), (Some("ui.key"), Some("A")));
    assert_eq!(answered.load(Ordering::SeqCst), 2);

    let folders = tool(&mut s, FOLDERS_TOOL, json!({})).unwrap();
    assert_eq!(folders["confined"], true);
    assert!(folders["write_folder"].as_str().is_some_and(|f| Path::new(f) == folder));

    std::fs::write(outside.join("secret.pdf"), b"%PDF-1.4").unwrap();
    let refused = s.session().unwrap().call("doc_open", &json!({"path": outside.join("secret.pdf").to_string_lossy()}));
    assert!(refused.is_err(), "a document outside the agent folders is refused beside the window");
    let _ = std::fs::remove_dir_all(base);
}

// Without consent or explicit command folders, neither window access nor an unconfined
// document session is authorized.
#[test]
fn not_allowed_means_no_window_tools_and_no_unconfined_session() {
    let base = temp("off");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = sessions(&dir, |_| false, &folder);

    let refused = tool(&mut s, "ui_state", json!({})).unwrap_err();
    assert!(refused.contains("consent is off"), "{refused}");
    assert!(s.session().is_err(), "missing consent cannot authorize an unconfined session");
    assert!(!folder.exists(), "no agent folder is made for an agent the person didn't let in");
    let _ = std::fs::remove_dir_all(base);
}

// A connection file a crashed app left behind (nothing listens on its port) is no window.
#[test]
fn a_stale_connection_file_is_no_window() {
    let base = temp("stale");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&dir).unwrap();
    // The connected client holds its local port for the test without listening on it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    publish(&dir, client.local_addr().unwrap().port(), &generate_token().unwrap());
    let mut s = sessions(&dir, |_| true, &folder);

    assert!(tool(&mut s, "ui_state", json!({})).is_err(), "nothing listens there");
    let folders = tool(&mut s, FOLDERS_TOOL, json!({})).unwrap();
    assert_eq!(folders["confined"], true, "the closed-app session for an allowed agent gets the agent folders");
    let _ = std::fs::remove_dir_all(base);
}

// A program on the published port that can't prove it holds the token gets nothing.
#[test]
fn a_window_without_the_token_is_refused() {
    let base = temp("token");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&dir).unwrap();
    let (port, answered) = fake_window(generate_token().unwrap());
    publish(&dir, port, &generate_token().unwrap());
    let mut s = sessions(&dir, |_| true, &folder);

    let refused = tool(&mut s, "ui_state", json!({})).unwrap_err();
    assert!(refused.contains("could not prove"), "{refused}");
    assert_eq!(answered.load(Ordering::SeqCst), 0, "no request reached it");
    let _ = std::fs::remove_dir_all(base);
}

/// `sessions` for a command given its own `--automation-read-root`/`--automation-write-root`.
fn sessions_with_roots(dir: &Path, folder: &Path, read: Option<&Path>, write: Option<&Path>) -> LiveSessions {
    let mut cfg = LiveConfig::new(dir.to_path_buf());
    cfg.allowed = |_| true;
    cfg.default_folder = Some(folder.to_path_buf());
    cfg.read_root = read.map(Path::to_path_buf);
    cfg.write_root = write.map(Path::to_path_buf);
    LiveSessions::new(cfg, Box::new(|roots| Ok(Automation::new().with_automation_roots(roots))))
}

// A command root given alone stays alone: the other direction isn't filled in from the agent
// folders of Preferences. The window holds agents to those Preferences folders (a Save writes the
// document's own path), so with other folders of its own the command doesn't reach the window.
#[test]
fn the_commands_own_folders_are_not_filled_in_from_preferences() {
    let base = temp("command-roots");
    let (dir, folder, input, outside) = (base.join("settings"), base.join("agents"), base.join("in"), base.join("elsewhere"));
    for d in [&dir, &folder, &input, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    let token = generate_token().unwrap();
    let (port, answered) = fake_window(token.clone());
    publish(&dir, port, &token);
    let mut s = sessions_with_roots(&dir, &folder, Some(&input), None);

    let folders = tool(&mut s, FOLDERS_TOOL, json!({})).unwrap();
    assert!(folders["read_folder"].as_str().is_some_and(|f| Path::new(f) == input));
    assert!(folders["write_folder"].is_null(), "no write folder was given, so none is used: {folders}");
    for path in [outside.join("x.pdf"), input.join("x.pdf")] {
        let refused = tool(&mut s, "ui_open", json!({"path": path.to_string_lossy()})).unwrap_err();
        assert!(refused.contains("window tools are off"), "{refused}");
    }
    assert!(tool(&mut s, "control_call", json!({"method": "ui.command", "params": {"id": "file.save"}})).is_err());
    assert_eq!(answered.load(Ordering::SeqCst), 0, "nothing was sent to the window");

    // The same folders as the window's: the window enforces them itself.
    let mut same = sessions_with_roots(&dir, &folder, Some(&folder), Some(&folder));
    let reply = tool(&mut same, "ui_state", json!({})).unwrap();
    assert_eq!(answered.load(Ordering::SeqCst), 1);
    // Bound to the folders checked, as absolute paths, which the window compares with its own
    // when it runs it.
    assert_eq!((reply["method"].as_str(), reply["params"]["method"].as_str()), (Some("agents.call"), Some("ui.state")));
    let checked = std::fs::canonicalize(&folder).unwrap();
    assert!(reply["params"]["folders"]["write"].as_str().is_some_and(|f| Path::new(f) == checked), "{reply}");
    let _ = std::fs::remove_dir_all(base);
}

// The person changing the agent folders keeps the command's open documents and their unsaved
// edits; only what the session may open and save follows the new folders.
#[test]
fn documents_stay_when_the_agent_folders_change() {
    let base = temp("folders-change");
    let (dir, folder, other) = (base.join("settings"), base.join("agents"), base.join("other"));
    for d in [&dir, &folder, &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    let token = generate_token().unwrap();
    let (port, _) = fake_window(token.clone());
    publish(&dir, port, &token);
    let mut s = sessions(&dir, |_| true, &folder);
    s.session().unwrap().call("doc_create", &json!({"from": "blank", "pages": 1, "width": 100, "height": 100})).unwrap();

    let other_text = other.to_string_lossy();
    std::fs::write(dir.join("agents.json"), json!({"readRoot": other_text, "writeRoot": other_text}).to_string()).unwrap();
    let folders = tool(&mut s, FOLDERS_TOOL, json!({})).unwrap();
    assert!(folders["write_folder"].as_str().is_some_and(|f| Path::new(f) == other), "{folders}");
    let documents = json_of(s.session().unwrap().call("doc_inspect", &json!({})).unwrap());
    assert_eq!(documents["documents"].as_array().map(Vec::len), Some(1), "the unsaved document is still open: {documents}");
    let _ = std::fs::remove_dir_all(base);
}

// With the app closed and agents allowed, the closed-app session too takes a command root given
// alone as it is, without a write folder from Preferences.
#[test]
fn a_closed_app_keeps_the_commands_own_folders_as_given() {
    let base = temp("closed-roots");
    let (dir, folder, input) = (base.join("settings"), base.join("agents"), base.join("in"));
    for d in [&dir, &folder, &input] {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut s = sessions_with_roots(&dir, &folder, Some(&input), None);
    std::fs::write(dir.join("agents.json"), json!({"whenAppClosed": "headless"}).to_string()).unwrap();

    let folders = tool(&mut s, FOLDERS_TOOL, json!({})).unwrap();
    assert!(folders["read_folder"].as_str().is_some_and(|f| Path::new(f) == input), "{folders}");
    assert!(folders["write_folder"].is_null(), "{folders}");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn withdrawing_consent_refuses_the_existing_session_without_explicit_roots() {
    let base = temp("withdraw-consent");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agents.json"), json!({"connectAgents": true}).to_string()).unwrap();
    let mut s = sessions(&dir, |consent| consent, &folder);
    assert!(s.session().is_ok(), "consent authorizes a scoped closed-window session");
    std::fs::write(dir.join("agents.json"), json!({"connectAgents": false}).to_string()).unwrap();
    assert!(s.session().is_err(), "withdrawal must not widen the existing session");
    let _ = std::fs::remove_dir_all(base);
}
