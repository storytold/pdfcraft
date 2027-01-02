//! One `claude -p` turn, run off the UI thread, and the stream it prints.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use super::model::{Effort, Model};

/// What one turn asks `claude` to do.
#[derive(Clone, Debug, Default)]
pub struct TurnRequest {
    /// The conversation to continue, from an earlier turn.
    pub session: Option<String>,
    /// Continue a copy of `session`, which itself stays as it is.
    pub fork: bool,
    /// With `fork`: only up to this message.
    pub at: Option<String>,
    pub prompt: String,
    /// Folders Claude may read besides the working folder.
    pub add_dirs: Vec<PathBuf>,
    /// The MCP config that serves the pdfcraft text tools.
    pub mcp_config: Option<PathBuf>,
    pub model: Model,
    pub effort: Effort,
    /// Stops the turn: kills the `claude` process.
    pub cancel: Arc<Cancel>,
}

/// A turn's stop switch. The runner puts its child process in here, so stopping kills it at once, from any thread.
#[derive(Debug, Default)]
pub struct Cancel {
    stopped: std::sync::atomic::AtomicBool,
    child: std::sync::Mutex<Option<std::process::Child>>,
}

impl Cancel {
    /// Stops the turn now.
    pub fn cancel(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = child.kill();
        }
    }

    pub fn is_set(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Keeps the child where `cancel` can reach it; kills it at once when the turn was stopped already.
    #[cfg(not(target_arch = "wasm32"))]
    fn adopt(&self, mut child: std::process::Child) {
        if self.is_set() {
            let _ = child.kill();
        }
        *self.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn take_child(&self) -> Option<std::process::Child> {
        self.child.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn stdio(&self) -> Option<(std::process::ChildStdin, std::process::ChildStdout, std::process::ChildStderr)> {
        let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let c = slot.as_mut()?;
        Some((c.stdin.take()?, c.stdout.take()?, c.stderr.take()?))
    }
}

/// One thing Claude did on the way to its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    /// Read the text of this page, counted from 1.
    ReadPage(usize),
    Search,
    Other,
}

impl Activity {
    /// What a call of `tool` with `input` was. The page caches name their files `p0003.md` for page 3.
    fn of(tool: &str, input: Option<&serde_json::Value>) -> Self {
        match tool {
            "Read" => input
                .and_then(|i| i.get("file_path")?.as_str())
                .and_then(|path| path.rsplit(['/', '\\']).next()?.strip_prefix('p')?.strip_suffix(".md"))
                .filter(|digits| digits.len() >= 4 && digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse().ok())
                .filter(|page| *page > 0)
                .map_or(Activity::Other, Activity::ReadPage),
            "Grep" | "Glob" | "mcp__pdfcraft__text_find" => Activity::Search,
            _ => Activity::Other,
        }
    }
}

/// What a turn reports while it runs.
#[derive(Clone, Debug)]
pub enum TurnEvent {
    Session(String),
    /// The tools Claude just used.
    Activity(Vec<Activity>),
    Delta(String),
    /// A message of Claude's is complete, under this id.
    Message(String),
    Done(Result<String, String>),
}

/// Starts a turn and returns its events; a fake one stands in for tests.
pub type Runner = Arc<dyn Fn(TurnRequest, craft::host::Wake) -> Receiver<TurnEvent> + Send + Sync>;

const READ_ONLY: &str = "Read,Grep,Glob";
/// The pdfcraft tools are reads; they need the id `doc_open` returns, so it is allowed too. `page_extract` writes files.
const ALLOWED: [&str; 6] = ["Read", "Grep", "Glob", "mcp__pdfcraft__doc_open", "mcp__pdfcraft__text_find", "mcp__pdfcraft__text_extract"];

/// The command line of a turn. The prompt is not here: it goes in on stdin.
pub fn args(req: &TurnRequest) -> Vec<String> {
    let mut a: Vec<String> =
        ["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--tools", READ_ONLY, "--allowedTools"]
            .map(String::from)
            .into();
    a.extend(ALLOWED.map(String::from));
    a.extend(["--model", req.model.id(), "--effort", req.effort.id()].map(String::from));
    for dir in &req.add_dirs {
        a.push("--add-dir".into());
        a.push(dir.to_string_lossy().into_owned());
    }
    if let Some(config) = &req.mcp_config {
        a.push("--mcp-config".into());
        a.push(config.to_string_lossy().into_owned());
    }
    // Always, also without a config: otherwise the CLI loads the user's own MCP servers, whose tools
    // fill the request and may do more than read.
    a.push("--strict-mcp-config".into());
    if let Some(session) = &req.session {
        a.push("--resume".into());
        a.push(session.clone());
        if req.fork {
            a.push("--fork-session".into());
            if let Some(message) = &req.at {
                a.extend(["--resume-session-at".into(), message.clone()]);
            }
        }
    }
    a
}

/// One line of `--output-format stream-json`, when it matters to the panel.
pub fn parse_line(line: &str) -> Option<TurnEvent> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    match v.get("type")?.as_str()? {
        "system" if v.get("subtype")?.as_str()? == "init" => Some(TurnEvent::Session(v.get("session_id")?.as_str()?.to_owned())),
        // A finished tool call; `content_block_start` comes earlier, but without its input.
        "assistant" => {
            let blocks = v.get("message")?.get("content")?.as_array()?;
            let calls = blocks.iter().filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use"));
            let activity: Vec<Activity> = calls.filter_map(|b| Some(Activity::of(b.get("name")?.as_str()?, b.get("input")))).collect();
            if activity.is_empty() { Some(TurnEvent::Message(v.get("uuid")?.as_str()?.to_owned())) } else { Some(TurnEvent::Activity(activity)) }
        }
        "stream_event" => {
            let delta = v.get("event")?.get("delta")?;
            if delta.get("type")?.as_str()? != "text_delta" {
                return None;
            }
            Some(TurnEvent::Delta(delta.get("text")?.as_str()?.to_owned()))
        }
        "result" => {
            let text = v.get("result").and_then(|r| r.as_str()).unwrap_or_default().trim().to_owned();
            let subtype = v.get("subtype").and_then(|t| t.as_str()).unwrap_or_default();
            let failed = v.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false) || subtype.starts_with("error");
            if !failed {
                return Some(TurnEvent::Done(Ok(text)));
            }
            // An error result may carry no `result`: say what it did carry.
            let errors: Vec<&str> =
                v.get("errors").and_then(|e| e.as_array()).map(|a| a.iter().filter_map(|e| e.as_str()).collect()).unwrap_or_default();
            let why = if !text.is_empty() {
                text
            } else if !errors.is_empty() {
                errors.join("; ")
            } else if !subtype.is_empty() {
                format!("{}: {}", tl!("Claude failed"), subtype.replace('_', " "))
            } else {
                tl!("Claude failed").to_string()
            };
            Some(TurnEvent::Done(Err(why)))
        }
        _ => None,
    }
}

/// How the error of a turn starts whose command could not be started at all.
pub const NOT_STARTED: &str = "Could not run the claude command. Install Claude Code and sign in first";

/// The runner that starts the user's own `claude` command.
#[cfg(not(target_arch = "wasm32"))]
pub fn cli_runner() -> Runner {
    Arc::new(|req, wake| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let send = |event| {
                let _ = tx.send(event);
                wake.wake();
            };
            if let Err(e) = run(&req, &send) {
                send(TurnEvent::Done(Err(e)));
            }
        });
        rx
    })
}

/// The folders to look for `claude` in: `PATH`, then where its installers put it. An app opened from
/// the desktop gets the system's short `PATH`, without the folders the person's shell adds.
#[cfg(not(target_arch = "wasm32"))]
fn search_dirs(path: Option<&std::ffi::OsStr>, home: Option<&std::path::Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    if cfg!(unix) {
        let in_home = [".local/bin", ".claude/local", ".nix-profile/bin", ".npm-global/bin"];
        let shared = ["/opt/homebrew/bin", "/usr/local/bin", "/run/current-system/sw/bin"];
        for dir in home.into_iter().flat_map(|h| in_home.map(|d| h.join(d))).chain(shared.map(PathBuf::from)) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// The `claude` command, able to find what it runs itself (an npm install needs `node`) in the same folders.
#[cfg(not(target_arch = "wasm32"))]
fn claude_command(path: Option<&std::ffi::OsStr>, home: Option<&std::path::Path>) -> std::process::Command {
    let dirs = search_dirs(path, home);
    let found = dirs.iter().filter(|d| d.is_absolute()).map(|d| d.join("claude")).find(|p| cfg!(unix) && p.is_file());
    let mut command = std::process::Command::new(found.unwrap_or_else(|| "claude".into()));
    if let Ok(joined) = std::env::join_paths(&dirs)
        && cfg!(unix)
    {
        command.env("PATH", joined);
    }
    command
}

#[cfg(not(target_arch = "wasm32"))]
fn run(req: &TurnRequest, send: &dyn Fn(TurnEvent)) -> Result<(), String> {
    use std::io::{BufRead as _, Read as _, Write as _};
    use std::process::Stdio;

    let child = claude_command(std::env::var_os("PATH").as_deref(), std::env::var_os("HOME").map(PathBuf::from).as_deref())
        .args(args(req))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", tl!(NOT_STARTED)))?;
    req.cancel.adopt(child);
    let (mut stdin, stdout, mut stderr) = req.cancel.stdio().ok_or_else(|| "no pipes".to_owned())?;
    let prompt = req.prompt.clone();
    // Written on its own thread so a large prompt cannot block reading the answer.
    std::thread::spawn(move || {
        let _ = stdin.write_all(prompt.as_bytes());
    });
    let stderr_text = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let mut done = false;
    for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some(event) = parse_line(&line) {
            done |= matches!(event, TurnEvent::Done(_));
            send(event);
        }
    }
    if let Some(mut child) = req.cancel.take_child() {
        let _ = child.wait();
    }
    if !done && !req.cancel.is_set() {
        let err = stderr_text.join().unwrap_or_default();
        let err = err.trim();
        send(TurnEvent::Done(Err(if err.is_empty() { tl!("Claude stopped without an answer").to_string() } else { err.to_owned() })));
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub fn cli_runner() -> Runner {
    Arc::new(|_, wake| {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(TurnEvent::Done(Err(tl!("Ask Claude is not available in the browser").to_string())));
        wake.wake();
        rx
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn claude_is_found_outside_the_short_path_of_a_desktop_launch() {
        let home = std::env::temp_dir().join(format!("pdfcraft-claude-home-{}", std::process::id()));
        let (local, own) = (home.join(".local/bin"), home.join("own"));
        for dir in [&local, &own] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("claude"), "").unwrap();
        }
        let program = |path: &std::ffi::OsStr| PathBuf::from(claude_command(Some(path), Some(&home)).get_program());
        let short = program("/pdfcraft-no-such-dir".as_ref());
        let shell = program(own.as_os_str());
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(short, local.join("claude"));
        assert_eq!(shell, own.join("claude"), "PATH comes first");
    }

    #[test]
    fn first_turn_has_no_resume_and_later_turns_resume() {
        let mut req = TurnRequest { prompt: "q".into(), add_dirs: vec!["/a".into()], ..Default::default() };
        let a = args(&req);
        assert!(a.iter().any(|x| x == "-p") && !a.iter().any(|x| x == "--resume"));
        assert!(a.windows(2).any(|w| w[0] == "--add-dir" && w[1] == "/a"));
        req.session = Some("s1".into());
        assert!(args(&req).windows(2).any(|w| w[0] == "--resume" && w[1] == "s1"));
        assert!(!args(&req).iter().any(|x| x == "--fork-session"));
    }

    #[test]
    fn a_fork_continues_a_copy_from_the_message_it_names() {
        let mut req = TurnRequest { session: Some("s1".into()), fork: true, ..Default::default() };
        assert!(args(&req).ends_with(&["--resume", "s1", "--fork-session"].map(String::from)));
        req.at = Some("m1".into());
        assert!(args(&req).ends_with(&["--fork-session", "--resume-session-at", "m1"].map(String::from)));
    }

    #[test]
    fn tools_are_read_only_and_mcp_is_strict() {
        let req = TurnRequest { prompt: "q".into(), mcp_config: Some("/m.json".into()), ..Default::default() };
        let a = args(&req);
        assert!(a.windows(2).any(|w| w[0] == "--tools" && w[1] == "Read,Grep,Glob"));
        assert!(a.windows(2).any(|w| w[0] == "--mcp-config" && w[1] == "/m.json"));
        assert!(a.iter().any(|x| x == "--strict-mcp-config"));
        let without = args(&TurnRequest { mcp_config: None, ..req });
        assert!(without.iter().any(|x| x == "--strict-mcp-config"), "the user's own servers stay out without a config too");
        assert!(!without.iter().any(|x| x == "--mcp-config"));
        assert!(!a.iter().any(|x| x.contains("Bash") || x.contains("Edit") || x.contains("Write")));
        // The tools need the id doc_open returns, and page_extract writes files.
        assert!(a.iter().any(|x| x == "mcp__pdfcraft__doc_open"));
        assert!(!a.iter().any(|x| x.contains("page_extract")));
    }

    #[test]
    fn args_carry_the_model_and_effort() {
        let a = args(&TurnRequest { model: Model::Haiku, effort: Effort::XHigh, ..Default::default() });
        assert!(a.windows(2).any(|w| w[0] == "--model" && w[1] == Model::Haiku.id()));
        assert!(a.windows(2).any(|w| w[0] == "--effort" && w[1] == "xhigh"));
    }

    #[test]
    fn finished_tool_calls_become_activity() {
        let activity = |block: &str| match parse_line(&format!(r#"{{"type":"assistant","message":{{"content":[{block}]}}}}"#)) {
            Some(TurnEvent::Activity(a)) => Some(a),
            None => None,
            other => panic!("not an activity: {other:?}"),
        };
        let read = |file: &str| activity(&format!(r#"{{"type":"tool_use","name":"Read","input":{{"file_path":"/c/abc/{file}"}}}}"#));
        assert_eq!(read("p0003.md"), Some(vec![Activity::ReadPage(3)]));
        assert_eq!(read("index.md"), Some(vec![Activity::Other]), "the index is not a page");
        assert_eq!(read("p0000.md"), Some(vec![Activity::Other]));
        assert_eq!(activity(r#"{"type":"tool_use","name":"Grep","input":{"pattern":"p0003.md"}}"#), Some(vec![Activity::Search]));
        assert_eq!(activity(r#"{"type":"tool_use","name":"mcp__pdfcraft__text_find","input":{}}"#), Some(vec![Activity::Search]));
        assert_eq!(activity(r#"{"type":"thinking","thinking":"p. 3"}"#), None);
        assert_eq!(activity(r#"{"type":"text","text":"Read p0003.md"}"#), None);
    }

    #[test]
    fn stream_lines_become_events() {
        assert!(matches!(parse_line(r#"{"type":"system","subtype":"init","session_id":"abc"}"#), Some(TurnEvent::Session(s)) if s == "abc"));
        assert!(
            matches!(parse_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi"}}}"#), Some(TurnEvent::Delta(t)) if t == "Hi")
        );
        assert!(matches!(parse_line(r#"{"type":"result","is_error":false,"result":"Hi there"}"#), Some(TurnEvent::Done(Ok(t))) if t == "Hi there"));
        assert!(matches!(parse_line(r#"{"type":"result","is_error":true,"result":"Not logged in"}"#), Some(TurnEvent::Done(Err(_)))));
        let text = r#"{"type":"assistant","uuid":"m1","message":{"content":[{"type":"text","text":"Hi"}]}}"#;
        assert!(matches!(parse_line(text), Some(TurnEvent::Message(m)) if m == "m1"));
        assert!(parse_line("not json").is_none());
    }

    #[test]
    fn an_error_result_without_text_still_says_what_failed() {
        let why = |line: &str| match parse_line(line) {
            Some(TurnEvent::Done(Err(e))) => e,
            other => panic!("not an error: {other:?}"),
        };
        assert!(why(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#).contains("error max turns"));
        assert!(why(r#"{"type":"result","subtype":"error_during_execution","is_error":false}"#).contains("error during execution"));
        assert_eq!(why(r#"{"type":"result","subtype":"error_x","is_error":true,"errors":["No conversation found"]}"#), "No conversation found");
    }
}
