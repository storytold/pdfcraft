//! Agents in the open window: while the ArtCraft Launcher's *Settings › AI agents* switch names
//! PdfCraft, the window serves its control channel to agents on loopback.
//!
//! The switch, the control server, its token and the connection file `pdfcraft-cli mcp` finds the
//! window by are the framework's (`craft::automation::agents::AgentSwitch` and `AgentLink`).
//! PdfCraft supplies its agent settings (`agents.json`, [`crate::agent_settings`]), answers the
//! requests with its own control methods ([`crate::control`]) and holds every file they open or
//! save to the agent folders ([`crate::agent_scope`]): those set in Preferences › AI Integrations,
//! or `Documents/ArtCraft/Agents/PdfCraft` for an empty one. Without a folder of a kind, that kind
//! of access is refused.

use std::path::{Path, PathBuf};

use craft::automation::ControlChannel;
use craft::automation::agents::{AgentLink, AgentLinkStatus, AgentSettings, AgentSwitch, LinkProblem};
use craft::control::agents::AgentFolders;
use craft::ui::runtime::windows::WindowHost;
use serde_json::{Value, json};

use crate::PdfCraftApp;
use crate::agent_scope::{self, Guard};

pub use crate::agent_settings::{SETTINGS_FILE, read_settings};

/// The id the ArtCraft Launcher's app list names PdfCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "pdfcraft";
/// The app's name in messages and its default agent folder (`Documents/ArtCraft/Agents/PdfCraft`).
pub const APP_NAME: &str = "PdfCraft";
/// The id of the Preferences page of the agent settings, and the key they sit under in its draft.
pub const PAGE: &str = "integrations";
/// The page's title in Preferences, as the other Craft apps name it.
pub const PAGE_TITLE: &str = "AI Integrations";

/// Saves the agent settings where `pdfcraft-cli mcp` reads them; `Err` says why it couldn't.
pub type SaveFn = Box<dyn Fn(&AgentSettings) -> Result<(), String>>;
/// What agents may open and save with these folders; `Err` says why a folder can't be used.
pub type GuardFn = Box<dyn Fn(&AgentFolders) -> Result<Guard, String>>;

/// Saves `settings` in `dir` (created when missing), replacing the file in one step, so a
/// `pdfcraft-cli mcp` reading it at the same time sees the old or the new settings, never half.
pub fn write_settings(dir: &Path, settings: &AgentSettings) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let text = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
    let partial = dir.join(format!("{SETTINGS_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, dir.join(SETTINGS_FILE)).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// The agents link of the open window.
pub struct Agents {
    /// The link; `None` while the launch options (`--control`) manage the control channel.
    link: Option<AgentLink>,
    /// The status shown while the launch options manage the control channel.
    launch: AgentLinkStatus,
    switch: AgentSwitch,
    settings: AgentSettings,
    save: SaveFn,
    guard_for: GuardFn,
    default_folder: Option<PathBuf>,
}

impl Agents {
    /// The link for the window, keeping its token and connection file in `settings_dir` and naming
    /// `app` (the version string) in the connection file, following `switch` with the saved
    /// `settings`; `save` stores the settings when the person changes them, `guard_for` turns the
    /// agent folders into the check every file an agent's request opens or saves goes through.
    pub fn new(settings_dir: PathBuf, app: String, switch: AgentSwitch, settings: AgentSettings, save: SaveFn, guard_for: GuardFn) -> Self {
        Self {
            link: Some(AgentLink::new(Some(settings_dir), app)),
            launch: AgentLinkStatus::default(),
            switch,
            settings,
            save,
            guard_for,
            default_folder: craft::control::agents::default_folder(APP_NAME),
        }
    }

    /// The window was started with `--control`, listening on `port`: that channel serves the whole
    /// run, the link stays off and Preferences says the launch options manage it.
    pub fn launched_with_control(mut self, port: Option<u16>) -> Self {
        self.link = None;
        self.launch.port = port;
        self.launch.launch_flags = true;
        self
    }

    /// `default` replaces the default agent folder (tests).
    pub fn with_default_folder(mut self, default: Option<PathBuf>) -> Self {
        self.default_folder = default;
        self
    }

    /// The saved agent settings.
    pub fn settings(&self) -> &AgentSettings {
        &self.settings
    }

    /// Where the link stands, for Preferences and `ui.state`.
    pub fn status(&self) -> &AgentLinkStatus {
        self.link.as_ref().map_or(&self.launch, AgentLink::status)
    }

    /// The suite's `AI-MCP` flag: the launcher's switch decides, and Preferences shows its state.
    pub fn mcp_flag(&self) -> bool {
        self.switch.mcp_flag()
    }

    /// Whether the launcher's switch lets agents use PdfCraft now.
    pub fn allowed(&self) -> bool {
        // PdfCraft had no agent consent of its own before the switch.
        self.switch.allows(false)
    }
}

impl PdfCraftApp {
    /// Lets agents into this window while the ArtCraft Launcher's switch names PdfCraft
    /// ([`crate::agents`]): their requests, the input they queue and the files the window opens
    /// and saves for them stay inside the agent folders.
    pub fn with_agents(&mut self, agents: Agents) {
        self.agents = Some(Box::new(agents));
    }

    /// Saves `settings` as the agent settings; the link applies them on the next pass. Refused
    /// while an agent's request or its input is handled: widening the agent folders is the
    /// person's choice.
    pub(crate) fn set_agent_settings(&mut self, settings: AgentSettings) -> Result<(), String> {
        let Some(agents) = self.agents.as_mut() else { return Err("this window lets no agents in".into()) };
        if agent_scope::confined() {
            return Err(format!("agents can't change the agent settings: the person sets them in Preferences › {PAGE_TITLE}"));
        }
        if settings.control_port > u32::from(u16::MAX) {
            return Err(format!("the control port must be 0 to {}, not {}", u16::MAX, settings.control_port));
        }
        (agents.save)(&settings)?;
        agents.settings = settings;
        Ok(())
    }

    /// What Preferences' Agents page needs: the saved settings, the link's status and the suite's
    /// `AI-MCP` flag; `None` when the window lets no agents in.
    pub(crate) fn agents_page_state(&self) -> Option<(AgentSettings, AgentLinkStatus, bool)> {
        let agents = self.agents.as_ref()?;
        Some((agents.settings().clone(), agents.status().clone(), agents.mcp_flag()))
    }

    /// `ui.state`'s `agents`: the link's status, the launcher's switch and the flag.
    pub(crate) fn agents_state(&self) -> Value {
        match self.agents.as_ref() {
            Some(agents) => json!({"status": agents.status(), "allowed": agents.allowed(), "mcpFlag": agents.mcp_flag()}),
            None => Value::Null,
        }
    }
}

/// Once a frame, before the control requests are answered: brings the link in line with the
/// launcher's switch and the saved settings. The control server starts, moves or stops; while it
/// runs, its requests are the window's control channel and run inside the agent folders.
pub(crate) fn sync(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let Some(agents) = app.agents.as_mut() else { return };
    let allowed = agents.allowed();
    let Some(link) = agents.link.as_mut() else { return };
    let update = link.sync(allowed.then_some(&agents.settings), &WindowHost::of(ctx));
    if update.stopped {
        // Keys and clicks an agent queued must not run once its folders are no longer in force.
        if app.agent_input.take().is_some() {
            WindowHost::of(ctx).withdraw_injected(egui::ViewportId::ROOT);
        }
        app.control = None;
    }
    if let Some(requests) = update.requests {
        app.control = Some(ControlChannel::new(requests));
    }
    if !update.changed {
        return;
    }
    app.agent_folders = None;
    app.agent_guard = Some(if link.status().port.is_none() {
        agent_scope::deny_all()
    } else {
        // Looked up only when something changed: the default folder is created on the way.
        let folders = agents.settings.folders_with(agents.default_folder.as_deref());
        match (agents.guard_for)(&folders) {
            Ok(guard) => {
                app.agent_folders = Some(folders);
                guard
            }
            Err(e) => {
                link.note(LinkProblem::App(format!("Agents can't open or save files: {e}")));
                agent_scope::deny_all()
            }
        }
    });
}

/// `agents.call {method, params, folders: {read, write}}`: runs `method` only while the agent
/// folders the window holds requests to are `folders`. `pdfcraft-cli mcp` started with folders of
/// its own checked that they are the window's; this binds the request to that check, so a change
/// in Preferences while the request is on its way can't let it run under other folders.
pub const BOUND_CALL: &str = "agents.call";

/// The method and params of an `agents.call` whose folders still hold; `Err` says why not.
pub(crate) fn bound_request(app: &PdfCraftApp, params: &Value) -> Result<(String, Value), String> {
    let method = params.get("method").and_then(Value::as_str).ok_or("agents.call needs a method")?;
    if method == BOUND_CALL {
        return Err("agents.call can't call itself".into());
    }
    let folder = |key: &str| match params.get("folders").and_then(|f| f.get(key)) {
        Some(Value::String(path)) => Ok(Some(PathBuf::from(path))),
        Some(Value::Null) => Ok(None),
        _ => Err(format!("agents.call needs folders.{key}: a path or null")),
    };
    let (read, write) = (folder("read")?, folder("write")?);
    let same = |a: &Option<PathBuf>, b: &Option<PathBuf>| match (a, b) {
        (Some(a), Some(b)) => std::fs::canonicalize(a).ok().is_some_and(|a| std::fs::canonicalize(b).ok().is_some_and(|b| a == b)),
        (None, None) => true,
        _ => false,
    };
    let held = app.agent_folders.as_ref().is_some_and(|now| same(&read, &now.read) && same(&write, &now.write));
    if !held {
        return Err(
            "the agent folders in PdfCraft's Preferences › AI Integrations changed; nothing was done: check agent_folders and try again".into()
        );
    }
    Ok((method.to_owned(), params.get("params").cloned().unwrap_or_else(|| json!({}))))
}
