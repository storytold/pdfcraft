//! `pdfcraft-cli mcp --headless --automation-read-root DIR --automation-write-root DIR`, on the real binary:
//! both spellings of the flags confine the server, and a malformed flag stops it instead of
//! leaving it unconfined.
#![cfg(feature = "mcp")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

/// `in/a.pdf` and `outside/secret.pdf`, blank one-page PDFs made by the binary itself.
fn folders(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("pdfcraft-cli-roots-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for d in ["in", "out", "outside"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    for f in ["in/a.pdf", "outside/secret.pdf"] {
        let script = json!([
            {"tool": "doc_create", "args": {"from": "blank", "pages": 1, "width": 100, "height": 100}},
            {"tool": "doc_save", "args": {"doc": 1, "path": f}},
        ]);
        std::fs::write(base.join("steps.json"), script.to_string()).unwrap();
        let out = Command::new(BIN).args(["run", "--script"]).arg(base.join("steps.json")).arg("--root").arg(&base).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    base
}

/// Run `mcp` (standalone `--headless` or the consent-aware entry), send `calls` as `tools/call`
/// requests and return the replies.
fn session_in_mode(flags: &[String], calls: &[(&str, Value)], standalone: bool) -> (Vec<Value>, String) {
    let config = std::env::temp_dir().join(format!("pdfcraft-roots-settings-{}", std::process::id()));
    let mode = if standalone { vec!["mcp", "--headless"] } else { vec!["mcp"] };
    // Explicit standalone mode, independent of this computer's window consent settings.
    let mut child = Command::new(BIN)
        .args(mode)
        .env("PDFCRAFT_CONFIG_DIR", &config)
        .env("HOME", &config)
        .env("USERPROFILE", &config)
        .env("CRAFT_MCP_DIR", config.join("launcher"))
        .args(flags)
        .env("CRAFT_FLAGS", "-AI-MCP")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = String::from("{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{}}\n");
    for (i, (name, args)) in calls.iter().enumerate() {
        let r = json!({"jsonrpc": "2.0", "id": i + 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
        input.push_str(&format!("{r}\n"));
    }
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies = String::from_utf8(out.stdout).unwrap().lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
    (replies, String::from_utf8(out.stderr).unwrap())
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn flags(spelling: &str, base: &Path) -> Vec<String> {
    let (r, w) = (s(&base.join("in")), s(&base.join("out")));
    if spelling == "equals" {
        vec![format!("--automation-read-root={r}"), format!("--automation-write-root={w}")]
    } else {
        vec!["--automation-read-root".into(), r, "--automation-write-root".into(), w]
    }
}

fn text(reply: &Value) -> String {
    reply["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn both_spellings_confine_the_server() {
    for (spelling, standalone) in [("equals", true), ("separate", true), ("equals", false), ("separate", false)] {
        let base = folders(spelling);
        let calls = [
            ("doc_open", json!({"path": s(&base.join("in/a.pdf"))})),
            ("doc_open", json!({"path": s(&base.join("outside/secret.pdf"))})),
            ("doc_save", json!({"doc": 1, "path": s(&base.join("out/copy.pdf"))})),
            ("doc_save", json!({"doc": 1, "path": s(&base.join("outside/copy.pdf"))})),
        ];
        let (replies, stderr) = session_in_mode(&flags(spelling, &base), &calls, standalone);
        assert_eq!(replies[0]["result"]["isError"], false, "{spelling}: {replies:?}");
        assert!(text(&replies[1]).contains("automation path rejected: outside the read root"), "{spelling}: {replies:?}");
        assert_eq!(replies[2]["result"]["isError"], false, "{spelling}: {replies:?}");
        assert!(text(&replies[3]).contains("automation path rejected: outside the write root"), "{spelling}: {replies:?}");
        assert!(base.join("out/copy.pdf").is_file() && !base.join("outside/copy.pdf").exists());
        if standalone {
            assert!(stderr.contains("files confined: read root") && stderr.contains("write root"), "{stderr}");
        } else {
            assert!(stderr.contains("the open PdfCraft window while agents may use it"), "{stderr}");
        }
    }
}

#[test]
fn a_root_left_out_grants_none_of_its_access() {
    let base = folders("one");
    let read_only = vec!["--automation-read-root".to_string(), s(&base.join("in"))];
    let calls = [("doc_open", json!({"path": s(&base.join("in/a.pdf"))})), ("doc_save", json!({"doc": 1, "path": s(&base.join("out/x.pdf"))}))];
    // The consent-aware entry takes one root as a scope; headless mode needs both (see below).
    let (replies, _) = session_in_mode(&read_only, &calls, false);
    assert_eq!(replies[0]["result"]["isError"], false);
    assert!(text(&replies[1]).contains("write authority is absent"), "{replies:?}");
    assert!(!base.join("out/x.pdf").exists());
}

#[test]
fn explicit_headless_refuses_to_start_without_both_roots() {
    let base = folders("none");
    let (read, write, dir) = (s(&base.join("in")), s(&base.join("out")), s(&base));
    // Each case names exactly the flags that are missing; `--root` alone does not stand in for them.
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (vec![], "--automation-read-root and --automation-write-root"),
        (vec!["--root", dir.as_str()], "--automation-read-root and --automation-write-root"),
        (vec!["--automation-read-root", read.as_str()], "missing --automation-write-root"),
        (vec!["--automation-write-root", write.as_str()], "missing --automation-read-root"),
        (vec!["--root", dir.as_str(), "--automation-write-root", write.as_str()], "missing --automation-read-root"),
    ];
    for (args, missing) in cases {
        let mut full = vec!["--headless"];
        full.extend(args.iter().copied());
        let stderr = fails(&full);
        assert!(stderr.contains("--headless needs both automation roots") && stderr.contains(missing), "{args:?}: {stderr}");
    }
}

fn fails(args: &[&str]) -> String {
    let out: Output = Command::new(BIN).arg("mcp").args(args).stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{args:?} should fail");
    assert!(out.stdout.is_empty(), "{args:?} must not start a server");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn malformed_flags_are_errors_not_a_missing_root() {
    let dir = s(&std::env::temp_dir());
    assert!(fails(&["--automation-read-root"]).contains("--automation-read-root needs a folder"));
    assert!(fails(&["--automation-write-root", "--compact"]).contains("--automation-write-root needs a folder; use --automation-write-root=<dir>"));
    assert!(fails(&["--automation-read-root="]).contains("--automation-read-root needs a non-empty folder"));
    assert!(fails(&["--automation-read-root", &dir, "--automation-read-root", &dir]).contains("--automation-read-root given twice"));
    assert!(fails(&["--automation-write-root", &dir, &format!("--automation-write-root={dir}")]).contains("--automation-write-root given twice"));
    let missing = fails(&["--automation-read-root", "/definitely/not/a/folder"]);
    assert!(missing.contains("mcp: cannot open the automation read root"), "{missing}");
    let file = std::env::current_exe().unwrap();
    assert!(fails(&["--automation-write-root", &s(&file)]).contains("cannot open the automation write root"));
}
