//! Plain `pdfcraft-cli mcp`: it looks for the open window the person lets agents into (with the
//! suite's AI-MCP flag the ArtCraft Launcher's switch, without it PdfCraft's own consent), and
//! works without one when there is none.
//!
//! Normal entry requires consent or explicit command scope for document operations.
#![cfg(feature = "mcp")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

#[test]
fn normal_entry_rechecks_consent_before_reusing_a_window_session() {
    use craft::automation::security::{AuthStep, ServerHandshake, generate_token};
    use craft::control::agents::{Connection, TOKEN_FILE, write_connection};
    use std::io::{BufRead, BufReader};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    let base = temp("window-consent");
    let scope = base.join("scope");
    std::fs::create_dir_all(&scope).unwrap();
    // An owned stand-in window answers only ordinary protocol requests. No real app is used.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let token = generate_token().unwrap();
    let token_file = base.join("settings").join(TOKEN_FILE);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&token_file).unwrap().write_all(token.as_bytes()).unwrap();
    write_connection(&base.join("settings"), &Connection::new(port, token_file, "Ordinary test window")).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let connections = Arc::new(AtomicUsize::new(0));
    let connected = connections.clone();
    let (done, counted) = (stop.clone(), calls.clone());
    let server = std::thread::spawn(move || {
        while !done.load(Ordering::SeqCst) {
            let Ok((stream, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(2));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut handshake = ServerHandshake::new();
            let mut authenticated = false;
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let reply = if authenticated {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let req: Value = serde_json::from_str(&line).unwrap();
                    json!({"id":req["id"],"ok":true,"result":{}})
                } else {
                    let (reply, step) = handshake.reply(&line, &token);
                    authenticated = step == AuthStep::Authenticated;
                    if authenticated {
                        connected.fetch_add(1, Ordering::SeqCst);
                    }
                    reply
                };
                if writeln!(writer, "{reply}").is_err() {
                    break;
                }
            }
        }
    });
    let prefs =
        |consent, control| json!({"connectAgents":consent,"allowAgentControl":control,"readRoot":scope,"writeRoot":scope,"whenAppClosed":"headless"});
    let request = |id, name| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":{}}});
    for mode in ["plain", "read-only", "common", "standalone"] {
        for setting in ["consent", "control"] {
            std::fs::write(base.join("settings/agents.json"), prefs(true, true).to_string()).unwrap();
            let mut command = Command::new(BIN);
            let before_connections = connections.load(Ordering::SeqCst);
            command.arg("mcp");
            match mode {
                "read-only" => {
                    command.arg("--automation-read-root").arg(&scope);
                }
                "common" => {
                    command.arg("--root").arg(&scope);
                }
                "standalone" => {
                    command.args(["--headless", "--automation-read-root"]).arg(&scope).args(["--automation-write-root"]).arg(&scope);
                }
                _ => {}
            }
            let mut child = command
                .env("HOME", &base)
                .env("USERPROFILE", &base)
                .env("CRAFT_FLAGS", "-AI-MCP")
                .env("CRAFT_MCP_DIR", base.join("launcher"))
                .env("PDFCRAFT_CONFIG_DIR", base.join("settings"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let mut exchange = |value: Value| {
                writeln!(input, "{value}").unwrap();
                let mut line = String::new();
                output.read_line(&mut line).unwrap();
                serde_json::from_str::<Value>(&line).unwrap()
            };
            let first = exchange(request(1, "doc_inspect"));
            assert_eq!(first["result"]["isError"], false, "{mode}: {first}");
            assert!(mode == "standalone" || connections.load(Ordering::SeqCst) > before_connections, "normal entry used the owned window");
            std::fs::write(base.join("settings/agents.json"), prefs(setting != "consent", setting != "control").to_string()).unwrap();
            let next = exchange(request(2, "doc_inspect"));
            assert_eq!(next["result"]["isError"], mode == "plain", "{mode}: {next}");
            if mode != "plain" && mode != "standalone" {
                let reply = exchange(request(3, "agent_folders"));
                let folders: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(folders["confined"], true);
                assert_eq!(Path::new(folders["read_folder"].as_str().unwrap()), scope);
                assert_eq!(folders["write_folder"].is_null(), mode == "read-only");
            }
            if mode != "standalone" {
                let reply = exchange(request(4, "ui_state"));
                assert_eq!(reply["result"]["isError"], true, "{mode}: {reply}");
            }
            drop(input);
            assert!(child.wait().unwrap().success());
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no window request is dispatched after permission is disabled");
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-live-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("settings")).unwrap();
    std::fs::create_dir_all(dir.join("launcher")).unwrap();
    dir
}

/// `mcp <flags>` with AI-MCP on, its settings in `base/settings` and a launcher that lists no app
/// (the switch off for PdfCraft); sends `requests` and returns the replies.
fn session(base: &Path, flags: &[&str], requests: &[Value]) -> Vec<Value> {
    session_with(base, "AI-MCP", flags, requests)
}

/// [`session`] with the suite's flags set to `suite_flags` (`-AI-MCP` turns the flag off).
fn session_with(base: &Path, suite_flags: &str, flags: &[&str], requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(BIN)
        .arg("mcp")
        .args(flags)
        .env("HOME", base)
        .env("USERPROFILE", base)
        .env("CRAFT_FLAGS", suite_flags)
        .env("CRAFT_MCP_DIR", base.join("launcher"))
        .env("PDFCRAFT_CONFIG_DIR", base.join("settings"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for r in requests {
        writeln!(stdin, "{r}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "normal MCP child failed: {}", out.status);
    String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn tool_names(reply: &Value) -> Vec<String> {
    reply["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

// Plain `mcp` offers the window tools and the folders tool; with the switch off they say what to
// do, and document tools refuse a session without consent or explicit scope.
#[test]
fn plain_mcp_offers_the_window_and_works_without_it() {
    let base = temp("plain");
    let call = |id: u64, name: &str| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": {}}});
    let replies = session(&base, &[], &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), call(2, "ui_state"), call(3, "doc_inspect")]);
    let names = tool_names(&replies[0]);
    assert!(names.iter().any(|n| n == "ui_state") && names.iter().any(|n| n == "agent_folders"), "{names:?}");
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(replies[1]["result"]["content"][0]["text"].as_str().unwrap().contains("consent is off"), "{}", replies[1]);
    assert_eq!(replies[2]["result"]["isError"], true, "consent is off and no scoped mode was configured: {}", replies[2]);
    let _ = std::fs::remove_dir_all(base);
}

// `--headless` never looks for the window: the tool list is the document tools alone.
#[test]
fn headless_mcp_has_no_window_tools() {
    let base = temp("headless");
    let folder = base.to_str().unwrap();
    let flags = ["--headless", "--automation-read-root", folder, "--automation-write-root", folder];
    let replies = session(&base, &flags, &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})]);
    let names = tool_names(&replies[0]);
    assert!(!names.iter().any(|n| n.starts_with("ui_") || n == "agent_folders"), "{names:?}");
    let _ = std::fs::remove_dir_all(base);
}

// `--when-closed` without a value stops the command instead of falling back to the saved choice.
#[test]
fn when_closed_needs_a_value() {
    let out = Command::new(BIN).args(["mcp", "--when-closed"]).stdin(Stdio::null()).output().unwrap();
    assert!(!out.status.success(), "a bare --when-closed must not start a server");
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--when-closed"), "{}", String::from_utf8_lossy(&out.stderr));
}

// Normal routed entry keeps --root as an additional boundary when consent is enabled.
// These are ordinary blank documents made in this test's own temporary folders.
#[test]
fn normal_common_root_preserves_saved_folders_and_guidance_options_work() {
    let base = temp("common-overlap");
    let common = base.join("project");
    let saved = common.join("agents");
    std::fs::create_dir_all(&saved).unwrap();
    let settings = base.join("settings/agents.json");
    let call = |id, name: &str, arguments: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let prefs = |consent| json!({"connectAgents":consent,"readRoot":saved,"writeRoot":saved,"whenAppClosed":"headless"});
    std::fs::write(&settings, prefs(true).to_string()).unwrap();
    let flags = ["--root", common.to_str().unwrap(), "--when-closed", "headless"];
    let replies = session_with(
        &base,
        "-AI-MCP",
        &flags,
        &[
            call(1, "agent_folders", json!({})),
            call(2, "doc_create", json!({"from":"blank","pages":1,"width":100,"height":100})),
            call(3, "doc_save", json!({"doc":1,"path":saved.join("ordinary.pdf")})),
            call(4, "doc_save", json!({"doc":1,"path":common.join("elsewhere.pdf")})),
        ],
    );
    let folders: Value = serde_json::from_str(replies[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(Path::new(folders["read_folder"].as_str().unwrap()), saved);
    assert_eq!(replies[2]["result"]["isError"], false, "{replies:?}");
    assert_eq!(replies[3]["result"]["isError"], true, "{replies:?}");
    assert!(saved.join("ordinary.pdf").exists() && !common.join("elsewhere.pdf").exists());
    // Saved folders alone are not authorization while consent is off.
    std::fs::write(&settings, prefs(false).to_string()).unwrap();
    let inspect = [call(1, "doc_inspect", json!({}))];
    let denied = session_with(&base, "-AI-MCP", &[], &inspect);
    let diagnostic = denied[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(denied[0]["result"]["isError"], true);
    assert!(diagnostic.contains("consent is off") && diagnostic.contains("--root DIR") && diagnostic.contains("--headless"), "{diagnostic}");
    // Each documented restart option works with the person's explicitly supplied scope.
    for options in [
        vec!["--root", common.to_str().unwrap()],
        vec!["--automation-read-root", saved.to_str().unwrap()],
        vec!["--automation-write-root", saved.to_str().unwrap()],
        vec!["--headless", "--automation-read-root", saved.to_str().unwrap(), "--automation-write-root", saved.to_str().unwrap()],
    ] {
        let replies = session_with(&base, "-AI-MCP", &options, &inspect);
        assert_eq!(replies[0]["result"]["isError"], false, "{options:?}: {replies:?}");
    }
    std::fs::remove_dir_all(base).unwrap();
}

// The normal entry keeps one permission boundary across absent, granted, revoked and older
// preferences. These requests inspect permission state only; no document or filesystem tool runs.
#[test]
fn own_consent_without_the_flag_never_falls_back_to_unconfined() {
    let base = temp("own-consent");
    let unavailable =
        Command::new(BIN).arg("mcp").env("CRAFT_FLAGS", "-AI-MCP").env("PDFCRAFT_CONFIG_DIR", "").stdin(Stdio::null()).output().unwrap();
    assert!(!unavailable.status.success() && unavailable.stdout.is_empty(), "missing settings cannot start an unscoped normal session");
    let call = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "agent_folders", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "doc_inspect", "arguments": {}}}),
    ];
    let closed = ["--when-closed", "headless"];
    for prefs in [json!({}), json!({"connectAgents": true}), json!({"connectAgents": false}), json!({"controlPort": 7878})] {
        std::fs::write(base.join("settings").join("agents.json"), prefs.to_string()).unwrap();
        let replies = session_with(&base, "-AI-MCP", &closed, &call);
        let result = &replies[0]["result"];
        assert_eq!(replies[1]["result"]["isError"], prefs["connectAgents"] != true, "document permission follows consent: {replies:?}");
        if prefs["connectAgents"] == true {
            assert_eq!(result["isError"], false, "{result}");
            let folders: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(folders["confined"], true);
        } else {
            assert_eq!(result["isError"], true, "no consent must not widen access: {result}");
        }
    }
    // An explicitly configured read-only scope remains available without window consent.
    let scope = base.join("scope");
    std::fs::create_dir_all(&scope).unwrap();
    let scope = scope.to_str().unwrap();
    let replies = session_with(&base, "-AI-MCP", &["--when-closed", "headless", "--automation-read-root", scope], &call);
    assert_eq!(replies[0]["result"]["isError"], false);
    let folders: Value = serde_json::from_str(replies[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(folders["confined"], true);
    assert!(folders["write_folder"].is_null(), "read-only scope must stay read-only");
    let common = session_with(&base, "-AI-MCP", &["--when-closed", "headless", "--root", scope], &call);
    assert_eq!(common[1]["result"]["isError"], false, "the existing common root remains an explicit scope");
    let _ = std::fs::remove_dir_all(base);
}
