//! Agents in the open window: the CLI's side of the ArtCraft Launcher's switch.
//!
//! While the launcher's *Settings › AI agents* switch names PdfCraft (behind the suite's `AI-MCP`
//! flag), the desktop app serves its control channel on loopback and publishes where in its
//! settings folder (`craft::automation::agents::AgentLink`, `pdfcraft_ui_egui::agents`). Plain
//! `pdfcraft-cli mcp` reads that file on every call ([`LiveSessions`], over the shared
//! `craft::control::agents::Live`), so an MCP client's configuration holds no port and no token,
//! and the app may start, quit or move to another port while the client stays connected. Adding
//! PdfCraft to MCP clients is the launcher's job (one entry for every Craft app); PdfCraft writes
//! no client configuration.
//!
//! The window answers its `ui.*` control methods, which the `ui_*` tools and `control_call`
//! reach. PdfCraft's document tools don't run in the window yet: while the window is the route
//! they run in a session of this command's own, held to the agent folders, and `ui_open` shows a
//! saved result in the window. Without consent, document calls require explicit command roots.
//! With consent and a closed app, the closed-app choice selects the scoped fallback.
//!
//! What is PdfCraft's here: its launcher id, its window client ([`Window`], which makes the app
//! prove it holds the token before the client proves it holds it too), its tools for the window
//! and its sessions (an [`Automation`] with the agent folders as automation roots).

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use craft::automation::client::CALL_TIMEOUT;
use craft::automation::protocol::MAX_RESPONSE_BYTES;
use craft::automation::security::{self, ProofRole};
use craft::control::agents::{
    self as shared, AgentFolders, Consent, FOLDERS_TOOL, FOLDERS_TOOL_DESCRIPTION, HeadlessFolders, Route, WhenAppClosed, folders_answer,
};
use pdfcraft_automation::file_access::AutomationRoots;
use pdfcraft_automation::mcp::Sessions;
use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

#[path = "../../../crates/ui-egui/src/agent_settings.rs"]
mod agent_settings;

pub use agent_settings::{read_prefs, read_settings};

/// The id the ArtCraft Launcher's app list names PdfCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "pdfcraft";
/// The app's name in messages and its default agent folder (`Documents/ArtCraft/Agents/PdfCraft`).
pub const APP_NAME: &str = "PdfCraft";
/// The desktop app's file name beside the CLI (without `.exe`).
pub const APP_EXE: &str = "pdfcraft";

/// How long connecting to the window may take: it is on this computer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest reply line read from the window: the server's own cap and the line's framing.
const MAX_REPLY_BYTES: u64 = MAX_RESPONSE_BYTES as u64 + 1024;

/// Whether the person lets agents use PdfCraft now: with the suite's `AI-MCP` flag, the
/// launcher's switch; without it, PdfCraft's own consent `connect_agents` (*Let AI agents use this
/// window* in Preferences › AI Integrations, `agent_settings::AgentPrefs`).
pub fn allowed_now(connect_agents: bool) -> bool {
    shared::agents_allowed(shared::mcp_flag(), shared::launcher_allows(LAUNCHER_APP_ID), connect_agents)
}

/// The desktop app's settings folder, chosen the way the app chooses it (`PDFCRAFT_CONFIG_DIR`, a
/// portable data folder beside the executables, else the platform's folder): the same names as
/// `pdfcraft_ui_egui::settings::PdfCraftSettings`. `None` when there is none (an empty
/// `PDFCRAFT_CONFIG_DIR`, no home folder).
pub fn settings_dir() -> Option<PathBuf> {
    use craft::settings::paths::{self, Portable, Probe};
    let portable = Portable { markers: &["portable.txt", "PdfCraft.portable"], dir: "PdfCraftData" };
    paths::resolve_named("pdfcraft", "PdfCraft", &portable, &craft::settings::Location::Auto, &Probe::default()).dir
}

// ---- The open window ---------------------------------------------------------------------------

/// One authenticated connection to the open window. The app proves it holds the token first
/// (`auth.challenge`), then the client answers with its own proof: the token never crosses the
/// wire, and a program that took a stale port learns nothing derived from it.
pub struct Window {
    addr: SocketAddr,
    token: String,
    conn: Option<Conn>,
    next_id: u64,
}

type Conn = (BufReader<TcpStream>, TcpStream);

impl Window {
    /// A client for the window on `127.0.0.1:port` with `token`; connects on the first call.
    pub fn new(port: u16, token: String) -> Self {
        Self { addr: SocketAddr::from(([127, 0, 0, 1], port)), token, conn: None, next_id: 1 }
    }

    /// Connects and runs the challenge handshake.
    pub fn connect(&mut self) -> Result<(), String> {
        self.conn = None;
        let stream = TcpStream::connect_timeout(&self.addr, CONNECT_TIMEOUT).map_err(|e| e.to_string())?;
        stream.set_nodelay(true).ok();
        stream.set_write_timeout(Some(CALL_TIMEOUT)).map_err(|e| e.to_string())?;
        let mut conn = (BufReader::new(stream.try_clone().map_err(|e| e.to_string())?), stream);
        let client_nonce = security::generate_nonce().map_err(|e| e.to_string())?;
        let challenge = round_trip(&mut conn, 0, security::CHALLENGE_METHOD, json!({"clientNonce": client_nonce}))?
            .map_err(|e| format!("{} refused challenge authentication ({e}); the agent token was not used", self.addr))?;
        let field = |key: &str| challenge.get(key).and_then(Value::as_str).filter(|v| security::is_hex256(v)).map(str::to_owned);
        let (Some(server_nonce), Some(server_proof)) = (field("serverNonce"), field("serverProof")) else {
            return Err(format!("{} answered the challenge without a proof; the agent token was not used", self.addr));
        };
        if !security::proof_matches(&self.token, ProofRole::Server, &client_nonce, &server_nonce, &server_proof) {
            return Err(format!("{} could not prove it holds PdfCraft's agent token; nothing was sent to it", self.addr));
        }
        let proof = security::handshake_proof(&self.token, ProofRole::Client, &client_nonce, &server_nonce).map_err(|e| e.to_string())?;
        round_trip(&mut conn, 0, security::AUTH_METHOD, json!({"proof": proof}))?.map_err(|e| format!("PdfCraft refused the agent token: {e}"))?;
        self.conn = Some(conn);
        Ok(())
    }

    /// One control request to the window. A lost connection is never sent again (the request may
    /// have run); the next call reconnects.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        if self.conn.is_none() {
            self.connect().map_err(|e| format!("the PdfCraft window is not reachable: {e}; `{method}`: nothing was sent"))?;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let Some(conn) = self.conn.as_mut() else { return Err("not connected".into()) };
        match round_trip(conn, id, method, params) {
            Ok(answer) => answer,
            Err(e) => {
                self.conn = None;
                Err(format!("lost the connection to the PdfCraft window ({e}); `{method}` may or may not have run: check the window before retrying"))
            }
        }
    }
}

/// Sends one request and reads the reply with its `id` (lines for other ids are skipped): `Err`
/// when the connection failed, `Ok(Err)` when the app answered with an error.
fn round_trip(conn: &mut Conn, id: u64, method: &str, params: Value) -> Result<Result<Value, String>, String> {
    let (reader, writer) = conn;
    let line = json!({"id": id, "method": method, "params": params}).to_string();
    writer.write_all(line.as_bytes()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + CALL_TIMEOUT;
    loop {
        let reply = read_line(reader, deadline)?;
        let v: Value = serde_json::from_slice(&reply).map_err(|e| format!("bad reply from the window: {e}"))?;
        if v.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        return Ok(if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(v.get("error").and_then(Value::as_str).unwrap_or("unknown error").to_owned())
        });
    }
}

/// One reply line, at most [`MAX_REPLY_BYTES`], read by `deadline`.
fn read_line(reader: &mut BufReader<TcpStream>, deadline: Instant) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("the window did not answer in time".into());
        }
        reader.get_ref().set_read_timeout(Some(left)).map_err(|e| e.to_string())?;
        let room = (MAX_REPLY_BYTES + 1).saturating_sub(line.len() as u64);
        // `read_until` keeps what it read before a timeout, so the line goes on where it stopped.
        match reader.by_ref().take(room).read_until(b'\n', &mut line) {
            Ok(0) => return Err("the window closed the connection".into()),
            Ok(_) if line.ends_with(b"\n") => return Ok(line),
            Ok(_) if line.len() as u64 > MAX_REPLY_BYTES => return Err("the window's reply is too long".into()),
            Ok(_) => return Err("the window closed the connection".into()),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
}

// ---- The tools for the window ------------------------------------------------------------------

/// The tools that reach the open window, by name: the control method each one sends.
const WINDOW_TOOLS: [(&str, &str); 6] = [
    ("ui_state", "ui.state"),
    ("ui_inspect", "ui.inspect"),
    ("ui_screenshot", "ui.screenshot"),
    ("ui_open", "ui.open"),
    ("ui_command", "ui.command"),
    ("control_call", ""),
];

/// The MCP entries of the window tools and [`FOLDERS_TOOL`].
fn tool_entries() -> Vec<Value> {
    let read_only =
        |title: &str| json!({"title": title, "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false});
    let acting =
        |title: &str| json!({"title": title, "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false});
    let object = |properties: Value, required: Vec<&str>| json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false});
    vec![
        json!({"name": FOLDERS_TOOL, "title": "Agent folders", "description": FOLDERS_TOOL_DESCRIPTION,
            "inputSchema": object(json!({}), vec![]), "annotations": read_only("Agent folders")}),
        json!({"name": "ui_state", "title": "Window state",
            "description": "The open PdfCraft window: its documents (name, path, page count, dirty), the active document, page and zoom, mode, panels, open dialog and notices. Needs the open window, with AI agents let in (Preferences › AI Integrations › Let AI agents use this window; with the suite's AI-MCP flag, ArtCraft Launcher › Settings › AI agents).",
            "inputSchema": object(json!({}), vec![]), "annotations": read_only("Window state")}),
        json!({"name": "ui_inspect", "title": "Window controls",
            "description": "The controls of the open PdfCraft window in tree order: id, role, label, value, rect (points), enabled, toggled, focused. Filter by query (words in the label), role or focused; limit caps the list. Needs the open window.",
            "inputSchema": object(json!({"query": {"type": "string"}, "role": {"type": "string"}, "focused": {"type": "boolean"}, "limit": {"type": "integer", "minimum": 1}}), vec![]),
            "annotations": read_only("Window controls")}),
        json!({"name": "ui_screenshot", "title": "Window screenshot",
            "description": "A PNG of the open PdfCraft window, or of region {x, y, width, height} in points. Needs the open window.",
            "inputSchema": object(json!({"region": {"type": "object", "properties": {"x": {"type": "number"}, "y": {"type": "number"}, "width": {"type": "number"}, "height": {"type": "number"}}}}), vec![]),
            "annotations": read_only("Window screenshot")}),
        json!({"name": "ui_open", "title": "Open in the window",
            "description": "Opens a file in the open PdfCraft window, as the person would. The file must be in the agent read folder (agent_folders). Needs the open window.",
            "inputSchema": object(json!({"path": {"type": "string"}}), vec!["path"]), "annotations": acting("Open in the window")}),
        json!({"name": "ui_command", "title": "Run a window command",
            "description": "Runs a PdfCraft menu command by id in the open window, as the menu would (control_call with method ui.commands lists the ids and whether each can run now). Needs the open window.",
            "inputSchema": object(json!({"id": {"type": "string"}}), vec!["id"]), "annotations": acting("Run a window command")}),
        json!({"name": "control_call", "title": "Window control method",
            "description": "Calls any method of the open PdfCraft window's control channel with raw params: ui.click, ui.key, ui.type, ui.set, ui.dialog.*, ui.commands, ui.quit and the others the automation README lists. Works with dialogs currently open in the window. Use the document tools for folder-scoped file operations. Needs the open window.",
            "inputSchema": object(json!({"method": {"type": "string"}, "params": {"type": "object"}}), vec!["method"]), "annotations": acting("Window control method")}),
    ]
}

/// The control method and params a window tool sends; `Err` for bad arguments.
fn window_request(tool: &str, method: &str, args: &Value) -> Result<(String, Value), String> {
    let args = match args {
        Value::Null => json!({}),
        Value::Object(_) => args.clone(),
        _ => return Err(format!("{tool} takes an object")),
    };
    if tool != "control_call" {
        return Ok((method.to_owned(), args));
    }
    let method = args.get("method").and_then(Value::as_str).ok_or("control_call needs a method, such as ui.click")?;
    if let Some(unknown) = args.as_object().and_then(|o| o.keys().find(|k| !matches!(k.as_str(), "method" | "params"))) {
        return Err(format!("control_call: unknown argument {unknown:?} (expected: method, params)"));
    }
    let params = match args.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(p @ Value::Object(_)) => p.clone(),
        Some(_) => return Err("control_call: params must be an object".into()),
    };
    Ok((method.to_owned(), params))
}

/// A window reply as tool content: a screenshot's PNG as an image after the rest of the reply.
fn window_content(mut reply: Value) -> Result<Vec<Content>, String> {
    let png = reply.as_object_mut().and_then(|o| o.remove("base64"));
    let Some(png) = png.as_ref().and_then(Value::as_str) else { return Ok(vec![Content::Json(reply)]) };
    let data = base64::engine::general_purpose::STANDARD.decode(png).map_err(|e| format!("the window's screenshot is not base64: {e}"))?;
    let (width, height) = png_size(&data).ok_or("the window's screenshot is not a PNG")?;
    Ok(vec![Content::Json(reply), Content::Png { data, width, height }])
}

/// The width and height a PNG's header names.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    let header = png.get(..24)?;
    if header.get(..8)? != b"\x89PNG\r\n\x1a\n" || header.get(12..16)? != b"IHDR" {
        return None;
    }
    let word = |at: usize| header.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
    Some((word(16)?, word(20)?))
}

// ---- The sessions ------------------------------------------------------------------------------

/// Agent folders `read` and `write`.
fn folders(read: Option<PathBuf>, write: Option<PathBuf>) -> AgentFolders {
    let mut folders = AgentFolders::default();
    folders.read = read;
    folders.write = write;
    folders
}

/// The folders of a session without a window the shared lookup chose.
pub struct Headless {
    folders: AgentFolders,
    roots: Option<Arc<AutomationRoots>>,
}

type SharedWindow = Arc<Mutex<Window>>;
type SharedHeadless = Arc<Headless>;

/// The automation roots for `folders`; `None` (nothing confined) only when `confine` is off and
/// there are no folders. `Err` when agent folders are wanted and none can be used.
fn roots_for(folders: &AgentFolders, confine: bool) -> Result<Option<Arc<AutomationRoots>>, String> {
    let roots = AutomationRoots::new(folders.read.as_deref(), folders.write.as_deref())?;
    if roots.is_none() && confine {
        return Err(
            "there is no agent folder (Documents/ArtCraft/Agents/PdfCraft could not be made, and none is set in Preferences › AI Integrations)"
                .into(),
        );
    }
    Ok(roots)
}

/// Makes the command's session from its first automation roots (with `--root`, if given).
pub type Maker = Box<dyn Fn(Option<Arc<AutomationRoots>>) -> Result<Automation, String>>;

/// What plain `pdfcraft-cli mcp` needs to find the window.
pub struct LiveConfig {
    /// The app's settings folder: connection file, token file and agent settings.
    pub config_dir: PathBuf,
    /// Overrides the app's closed-app choice (`--when-closed`).
    pub when_closed: Option<WhenAppClosed>,
    /// The command's own folders (`--automation-read-root`, `--automation-write-root`).
    pub read_root: Option<PathBuf>,
    pub write_root: Option<PathBuf>,
    /// An additional document boundary; supplies fallback folders only without consent.
    pub common_root: Option<PathBuf>,
    /// Starts the app; `None` when this install can't.
    pub launch: Option<shared::LaunchFn>,
    pub launch_timeout: Duration,
    /// Whether agents may use the app now ([`allowed_now`]); tests replace it.
    pub allowed: fn(bool) -> bool,
    /// The default agent folder for an empty folder setting; tests replace it.
    pub default_folder: Option<PathBuf>,
}

impl LiveConfig {
    /// The settings in `config_dir`, the launcher's switch and the default agent folder.
    pub fn new(config_dir: PathBuf) -> Self {
        Self {
            config_dir,
            when_closed: None,
            read_root: None,
            write_root: None,
            common_root: None,
            launch: None,
            launch_timeout: shared::LAUNCH_TIMEOUT,
            allowed: allowed_now,
            default_folder: shared::default_folder(APP_NAME),
        }
    }
}

/// Plain `pdfcraft-cli mcp`: the window tools go to the open window while the person lets agents
/// use it; the document tools run in one session of this command's for its whole run, as plain
/// `mcp` always had. Its documents stay when the route or the folders change; what it may open
/// and save follows the route: the agent folders while the window is the route, otherwise the
/// folders the shared lookup chose (the closed-app choice).
pub struct LiveSessions {
    live: shared::Live<SharedWindow, SharedHeadless>,
    make: Maker,
    config_dir: PathBuf,
    default_folder: Option<PathBuf>,
    command_folders: AgentFolders,
    common_root: Option<PathBuf>,
    allowed: fn(bool) -> bool,
    session: Option<Automation>,
    /// The folders the session holds now, and whether it is confined.
    applied: Option<(AgentFolders, bool)>,
}

impl LiveSessions {
    pub fn new(cfg: LiveConfig, make: Maker) -> Self {
        let LiveConfig { config_dir, when_closed, read_root, write_root, common_root, launch, launch_timeout, allowed, default_folder } = cfg;
        let consent = move |dir: &Path| {
            let prefs = read_prefs(dir);
            Consent::new(allowed(prefs.connect_agents), prefs.settings)
        };
        let connect = |w: &shared::Window| -> Result<SharedWindow, String> {
            let mut window = Window::new(w.port, w.token.clone());
            window.connect()?;
            Ok(Arc::new(Mutex::new(window)))
        };
        let command_folders = folders(read_root.clone(), write_root.clone());
        let fallback_config = config_dir.clone();
        let kept_common_root = common_root.clone();
        let headless = move |wanted: &HeadlessFolders| -> Result<SharedHeadless, String> {
            let prefs = read_prefs(&fallback_config);
            let consent = allowed(prefs.connect_agents) && prefs.settings.allow_agent_control;
            // The command's own roots count as a pair, as given: the shared lookup fills a root the
            // command left out from Preferences, which would grant access the command didn't.
            let folders = if command_folders.read.is_some() || command_folders.write.is_some() {
                command_folders.clone()
            } else if !consent {
                let Some(root) = &common_root else {
                    return Err(
                        "window automation consent is off or agent control is disabled; enable Let AI agents use this window and Allow Agent Control in Preferences › AI Integrations (with AI-MCP, use the ArtCraft Launcher's AI agents switch), then restart the MCP client; or restart with --root DIR, --automation-read-root DIR and/or --automation-write-root DIR for a scoped document session, or explicit --headless with --automation-read-root DIR and --automation-write-root DIR for standalone mode"
                            .into(),
                    );
                };
                folders(Some(root.clone()), Some(root.clone()))
            } else {
                folders(wanted.read.first().cloned(), wanted.write.clone())
            };
            // A consent change must never turn a routed session into an unconfined one.
            // Explicit command roots still authorize only their own kind of access.
            let roots = roots_for(&folders, true)?;
            Ok(Arc::new(Headless { folders, roots }))
        };
        let mut shared_cfg = shared::LiveConfig::new(APP_NAME, config_dir.clone(), consent, connect, headless);
        shared_cfg.when_closed = when_closed;
        shared_cfg.read_roots = read_root.iter().cloned().collect();
        shared_cfg.write_root = write_root.clone();
        shared_cfg.launch = launch;
        shared_cfg.launch_timeout = launch_timeout;
        shared_cfg.default_folder = default_folder.clone();
        let command_folders = folders(read_root, write_root);
        Self {
            live: shared::Live::new(shared_cfg),
            make,
            config_dir,
            default_folder,
            command_folders,
            common_root: kept_common_root,
            allowed,
            session: None,
            applied: None,
        }
    }

    fn window_allowed_now(&self) -> bool {
        let prefs = read_prefs(&self.config_dir);
        (self.allowed)(prefs.connect_agents) && prefs.settings.allow_agent_control
    }

    /// Whether the command was given folders of its own: then they alone count, as given (a root
    /// left out grants none of its access), not filled in from Preferences.
    fn has_command_folders(&self) -> bool {
        self.command_folders.read.is_some() || self.command_folders.write.is_some()
    }

    /// The folders agents in the open window use: the command's own, else the agent folders of
    /// Preferences (the default agent folder for an empty one).
    fn window_folders(&self) -> AgentFolders {
        if self.has_command_folders() {
            return self.command_folders.clone();
        }
        read_settings(&self.config_dir).folders_with(self.default_folder.as_deref())
    }

    /// The folders the session uses now, and whether it is confined.
    fn current_folders(&mut self) -> Result<(AgentFolders, bool), String> {
        self.session()?;
        Ok(self.applied.clone().unwrap_or_default())
    }

    /// Whether the window tools may be used. The window holds an agent's requests to its own agent
    /// folders (Preferences, or the default agent folder) for every file it opens or saves (Save,
    /// Save As, exports, file picks), and it never sees the command's roots. So a command given
    /// folders of its own reaches the window only when they are the same folders; otherwise a Save
    /// in the window could write where the command may not.
    fn check_window_folders(&self) -> Result<(), String> {
        if !self.has_command_folders() {
            return Ok(());
        }
        let window = read_settings(&self.config_dir).folders_with(self.default_folder.as_deref());
        let same = |a: &Option<PathBuf>, b: &Option<PathBuf>| match (a, b) {
            (Some(a), Some(b)) => std::fs::canonicalize(a).ok().is_some_and(|a| std::fs::canonicalize(b).ok().is_some_and(|b| a == b)),
            (None, None) => true,
            _ => false,
        };
        if same(&self.command_folders.read, &window.read) && same(&self.command_folders.write, &window.write) {
            return Ok(());
        }
        Err(
            "this command was started with folders of its own (--automation-read-root/--automation-write-root), and the PdfCraft window holds agents to the agent folders of its Preferences › AI Integrations instead, so the window tools are off: start the command without those flags, or set the same folders there. The document tools work."
                .into(),
        )
    }
}

impl Sessions for LiveSessions {
    fn session(&mut self) -> Result<&mut Automation, String> {
        let (folders, roots) = match self.live.resolve()? {
            Route::Headless(h) => (h.folders.clone(), h.roots.clone()),
            Route::Window(_) if !self.window_allowed_now() => {
                // A still-listening window does not authorize reuse of this CLI session.
                let folders = if self.has_command_folders() {
                    self.command_folders.clone()
                } else if let Some(root) = &self.common_root {
                    folders(Some(root.clone()), Some(root.clone()))
                } else {
                    return Err("window automation consent is off or agent control is disabled; restart with --root DIR or explicit automation roots for a scoped document session, or explicit --headless with both --automation-read-root DIR and --automation-write-root DIR for standalone mode".into());
                };
                let roots = roots_for(&folders, true)?;
                (folders, roots)
            }
            Route::Window(_) => {
                let folders = self.window_folders();
                if self.session.is_some() && self.applied.as_ref().is_some_and(|(kept, confined)| *confined && *kept == folders) {
                    return self.session.as_mut().ok_or_else(|| "no session".to_string());
                }
                let roots = roots_for(&folders, true).map_err(|e| format!("PdfCraft's agent folders can't be used: {e}"))?;
                (folders, roots)
            }
        };
        let want = (folders, roots.is_some());
        if self.session.is_none() || self.applied.as_ref() != Some(&want) {
            // The open documents and their undo history stay; only the folders change, and every
            // later open or save is checked against the new ones.
            let session = match self.session.take() {
                Some(session) => session.with_automation_roots(roots),
                None => (self.make)(roots)?,
            };
            self.session = Some(session);
            self.applied = Some(want);
        }
        self.session.as_mut().ok_or_else(|| "no session".to_string())
    }

    fn extra_tools(&self) -> Vec<Value> {
        tool_entries()
    }

    fn call_extra(&mut self, name: &str, args: &Value) -> Option<Result<Vec<Content>, String>> {
        if name == FOLDERS_TOOL {
            if args.as_object().is_some_and(|o| !o.is_empty()) {
                return Some(Err(format!("{FOLDERS_TOOL} takes no arguments")));
            }
            return Some(self.current_folders().map(|(folders, confined)| {
                let mut answer = folders_answer(&folders);
                answer["confined"] = json!(confined);
                vec![Content::Json(answer)]
            }));
        }
        let (_, method) = WINDOW_TOOLS.iter().find(|(tool, _)| *tool == name)?;
        Some(window_request(name, method, args).and_then(|(method, params)| {
            self.check_window_folders()?;
            // With folders of its own, the request carries them: the window runs it only while
            // they are still its agent folders. They go as absolute paths, so the window compares the
            // folders checked here, not the given ones read from its own working folder.
            let (method, params) = if self.has_command_folders() {
                let path = |p: &Option<PathBuf>| -> Result<Value, String> {
                    match p {
                        Some(p) => std::fs::canonicalize(p)
                            .map(|p| json!(p.to_string_lossy()))
                            .map_err(|e| format!("this command's folder {} can't be used: {e}", p.display())),
                        None => Ok(Value::Null),
                    }
                };
                let folders = json!({"read": path(&self.command_folders.read)?, "write": path(&self.command_folders.write)?});
                ("agents.call".to_owned(), json!({"method": method, "params": params, "folders": folders}))
            } else {
                (method, params)
            };
            match self.live.resolve()? {
                Route::Window(window) => {
                    if !self.window_allowed_now() {
                        return Err("window automation consent is off or agent control is disabled; window tools are unavailable".into());
                    }
                    window_content(window.lock().unwrap_or_else(PoisonError::into_inner).call(&method, params)?)
                }
                Route::Headless(_) => Err(format!(
                    "{name} needs the open PdfCraft window, and this session works without one: open PdfCraft with AI agents let in (Preferences › AI Integrations › Let AI agents use this window; with the suite's AI-MCP flag, ArtCraft Launcher › Settings › AI agents). The document tools work here."
                )),
            }
        }))
    }

    fn instructions(&self) -> Option<&str> {
        Some(
            "While PdfCraft's window is open and AI agents may use it (Preferences › AI Integrations › Let AI agents use this window; with the suite's AI-MCP flag, ArtCraft Launcher › Settings › AI agents), ui_state, ui_inspect, \
             ui_screenshot, ui_open, ui_command and control_call drive that window. The document tools work on documents this session \
             opens itself, not on the window's tabs: open and save files in the folders agent_folders names, and show a saved result in \
             the window with ui_open.",
        )
    }
}

#[cfg(test)]
mod tests;
