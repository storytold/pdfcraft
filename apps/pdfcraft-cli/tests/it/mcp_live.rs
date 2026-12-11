//! Plain `pdfcraft-cli mcp`: it looks for the open window the person lets agents into (with the
//! suite's AI-MCP flag the ArtCraft Launcher's switch, without it PdfCraft's own consent), and
//! works without one when there is none.
#![cfg(feature = "mcp")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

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
    String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn tool_names(reply: &Value) -> Vec<String> {
    reply["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

// Plain `mcp` offers the window tools and the folders tool; with the switch off they say what to
// do, and the document tools work in a session without a window.
#[test]
fn plain_mcp_offers_the_window_and_works_without_it() {
    let base = temp("plain");
    let call = |id: u64, name: &str| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": {}}});
    let replies = session(&base, &[], &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), call(2, "ui_state"), call(3, "doc_inspect")]);
    let names = tool_names(&replies[0]);
    assert!(names.iter().any(|n| n == "ui_state") && names.iter().any(|n| n == "agent_folders"), "{names:?}");
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(replies[1]["result"]["content"][0]["text"].as_str().unwrap().contains("needs the open PdfCraft window"), "{}", replies[1]);
    assert_eq!(replies[2]["result"]["isError"], false, "{}", replies[2]);
    let _ = std::fs::remove_dir_all(base);
}

// `--headless` never looks for the window: the tool list is the document tools alone.
#[test]
fn headless_mcp_has_no_window_tools() {
    let base = temp("headless");
    let replies = session(&base, &["--headless"], &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})]);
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

// Without the AI-MCP flag, PdfCraft's own consent (Let AI agents use this window in Preferences › AI
// Integrations) lets plain `mcp` look for the open window, as the launcher's switch does with the
// flag; without that consent `mcp` stays a session without a window.
#[test]
fn own_consent_without_the_flag_offers_the_open_window() {
    let window_tools = |names: &[String]| names.iter().filter(|n| n.starts_with("ui_") || *n == "agent_folders").count();
    let list = [json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})];
    let base = temp("own-consent");
    let closed = ["--when-closed", "headless"];
    let before = tool_names(&session_with(&base, "-AI-MCP", &closed, &list)[0]);
    std::fs::write(base.join("settings").join("agents.json"), r#"{"connectAgents": true}"#).unwrap();
    let after = tool_names(&session_with(&base, "-AI-MCP", &closed, &list)[0]);
    assert!(window_tools(&after) > window_tools(&before), "consent adds the window tools: {before:?} -> {after:?}");
    assert!(after.len() > before.len() && before.iter().all(|n| after.contains(n)), "the document tools stay: {before:?} -> {after:?}");
    std::fs::write(base.join("settings").join("agents.json"), r#"{"controlPort": 7878}"#).unwrap();
    let refused = tool_names(&session_with(&base, "-AI-MCP", &closed, &list)[0]);
    assert!(window_tools(&refused) < window_tools(&after), "a saved Control Port without the consent keeps agents out: {refused:?}");
    let _ = std::fs::remove_dir_all(base);
}
