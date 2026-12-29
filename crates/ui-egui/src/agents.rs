//! Agents in the open window: while the person lets agents use PdfCraft, the window serves its
//! control channel to agents on loopback. Without the suite's `AI-MCP` flag that is PdfCraft's own
//! consent in Preferences › AI Integrations ([`AgentPrefs::connect_agents`]); with the flag, the
//! ArtCraft Launcher's *Settings › AI agents* switch.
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

pub use crate::agent_settings::{AgentPrefs, CONNECT_AGENTS, SETTINGS_FILE, read_prefs, read_settings};

/// The id the ArtCraft Launcher's app list names PdfCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "pdfcraft";
/// The app's name in messages and its default agent folder (`Documents/ArtCraft/Agents/PdfCraft`).
pub const APP_NAME: &str = "PdfCraft";
/// The id of the Preferences page of the agent settings, and the key they sit under in its draft.
pub const PAGE: &str = "integrations";
/// The page's title in Preferences, as the other Craft apps name it.
pub const PAGE_TITLE: &str = "AI Integrations";

/// Saves the agent settings where `pdfcraft-cli mcp` reads them; `Err` says why it couldn't.
pub type SaveFn = Box<dyn Fn(&AgentPrefs) -> Result<(), String>>;
/// What agents may open and save with these folders; `Err` says why a folder can't be used.
pub type GuardFn = Box<dyn Fn(&AgentFolders) -> Result<Guard, String>>;

/// The saved form of `prefs` ([`SETTINGS_FILE`]): the framework's settings, flat, and
/// [`CONNECT_AGENTS`].
pub fn prefs_json(prefs: &AgentPrefs) -> Value {
    let mut saved = serde_json::to_value(&prefs.settings).unwrap_or_else(|_| Value::Object(Default::default()));
    if let Value::Object(map) = &mut saved {
        map.insert(CONNECT_AGENTS.into(), Value::Bool(prefs.connect_agents));
    }
    saved
}

/// Saves `prefs` in `dir` (created when missing), replacing the file in one step, so a
/// `pdfcraft-cli mcp` reading it at the same time sees the old or the new settings, never half.
pub fn write_settings(dir: &Path, prefs: &AgentPrefs) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let text = serde_json::to_vec_pretty(&prefs_json(prefs)).map_err(std::io::Error::other)?;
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
    /// PdfCraft's own consent, which decides without the `AI-MCP` flag ([`AgentPrefs::connect_agents`]).
    connect_agents: bool,
    save: SaveFn,
    guard_for: GuardFn,
    default_folder: Option<PathBuf>,
}

impl Agents {
    /// The link for the window, keeping its token and connection file in `settings_dir` and naming
    /// `app` (the version string) in the connection file, following `switch` with the saved
    /// `settings`; `save` stores the settings when the person changes them, `guard_for` turns the
    /// agent folders into the check every file an agent's request opens or saves goes through.
    pub fn new(settings_dir: PathBuf, app: String, switch: AgentSwitch, settings: impl Into<AgentPrefs>, save: SaveFn, guard_for: GuardFn) -> Self {
        let AgentPrefs { settings, connect_agents } = settings.into();
        Self {
            link: Some(AgentLink::new(Some(settings_dir), app)),
            launch: AgentLinkStatus::default(),
            switch,
            settings,
            connect_agents,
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

    /// Whether agents may use the open window now: with the suite's `AI-MCP` flag the launcher's
    /// switch, without it PdfCraft's own consent ([`AgentPrefs::connect_agents`]).
    pub fn allowed(&self) -> bool {
        self.switch.allows(self.connect_agents)
    }

    /// The saved agent settings with PdfCraft's own consent.
    pub fn prefs(&self) -> AgentPrefs {
        AgentPrefs { settings: self.settings.clone(), connect_agents: self.connect_agents }
    }
}

impl PdfCraftApp {
    /// Lets agents into this window while the person lets them use PdfCraft ([`crate::agents`]):
    /// their requests, the input they queue and the files the window opens
    /// and saves for them stay inside the agent folders.
    pub fn with_agents(&mut self, agents: Agents) {
        self.agents = Some(Box::new(agents));
    }

    /// Saves `prefs` as the agent settings; the link applies them on the next pass. Only the
    /// person's own Preferences change them: refused while an agent's request or its input is
    /// handled, so an agent can't grant or keep its own consent (`connectAgents`, Allow Agent
    /// Control, Control Port) or widen its folders, and refused all run long in a window started
    /// with `--control`, whose requests and input a script sends.
    pub(crate) fn set_agent_settings(&mut self, prefs: AgentPrefs) -> Result<(), String> {
        let Some(agents) = self.agents.as_mut() else { return Err("this window lets no agents in".into()) };
        if agent_scope::confined() {
            return Err(format!("agents can't change the agent settings: the person sets them in Preferences › {PAGE_TITLE}"));
        }
        if agents.link.is_none() {
            return Err("the agent settings can't be changed while PdfCraft runs with --control; change them in a run without it".into());
        }
        if prefs.settings.control_port > u32::from(u16::MAX) {
            return Err(format!("the control port must be 0 to {}, not {}", u16::MAX, prefs.settings.control_port));
        }
        (agents.save)(&prefs)?;
        agents.settings = prefs.settings;
        agents.connect_agents = prefs.connect_agents;
        Ok(())
    }

    /// What Preferences' Agents page needs: the saved settings, the link's status and the suite's
    /// `AI-MCP` flag; `None` when the window lets no agents in.
    pub(crate) fn agents_page_state(&self) -> Option<(AgentPrefs, AgentLinkStatus, bool)> {
        let agents = self.agents.as_ref()?;
        Some((agents.prefs(), agents.status().clone(), agents.mcp_flag()))
    }

    /// `ui.state`'s `agents`: the link's status, the launcher's switch and the flag.
    pub(crate) fn agents_state(&self) -> Value {
        match self.agents.as_ref() {
            Some(agents) => json!({"status": agents.status(), "allowed": agents.allowed(), "mcpFlag": agents.mcp_flag()}),
            None => Value::Null,
        }
    }
}

/// Applies the current consent before raw input and again before admitting control requests.
pub(crate) fn sync(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let Some(agents) = app.agents.as_mut() else { return };
    let allowed = agents.allowed();
    let Some(link) = agents.link.as_mut() else { return };
    let host = WindowHost::of(ctx);
    let update = link.sync(allowed.then_some(&agents.settings), &host);
    let mut folders_changed = false;
    if update.changed {
        let previous_folders = app.agent_folders.take();
        app.agent_guard = Some(if link.status().port.is_none() {
            agent_scope::deny_all()
        } else {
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
        folders_changed = app.agent_folders != previous_folders;
    }
    if update.stopped || folders_changed {
        // Retargeting keeps queued keys and text. End the input session to drop pending steps
        // and release held synthetic input before the platform supplies the next frame.
        host.end_injection();
        app.retire_agent_input();
        if let Some(channel) = app.control.as_mut() {
            channel.input_cancelled("agent access or folders changed");
        }
    }
    if update.stopped {
        app.control = None;
    }
    if let Some(requests) = update.requests {
        app.control = Some(ControlChannel::new(requests));
    }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use craft::automation::agents::AgentSwitch;
    use craft::host::{AppInfo, Host, Wake};
    use craft::platform::open::FileIntake;
    use craft::platform::watch::FileWatch;

    use super::*;

    /// An app whose agent settings live in `dir`, PdfCraft's own consent off, without the flag.
    fn app(dir: &Path) -> PdfCraftApp {
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "test" }).build();
        let services = crate::AppServices::new(
            Wake::none(),
            craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::SystemClipboard::new()),
            None,
            None,
            FileIntake::new(Wake::none()).0,
            FileWatch::new(Wake::none()).inline(),
        );
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        let save_dir = dir.to_path_buf();
        let save: SaveFn = Box::new(move |prefs| write_settings(&save_dir, prefs).map_err(|e| e.to_string()));
        let guard_for: GuardFn = Box::new(|_| Ok(agent_scope::deny_all()));
        let mut agents = Agents::new(dir.to_path_buf(), "PdfCraft test".into(), AgentSwitch::fixed(false, false), read_prefs(dir), save, guard_for);
        agents.link = agents.link.take().map(|link| link.jobs(Arc::new(craft::host::InlineJobs)));
        app.with_agents(agents);
        app
    }

    fn consent(app: &PdfCraftApp, dir: &Path) -> (bool, bool) {
        (app.agents_page_state().unwrap().0.connect_agents, read_prefs(dir).connect_agents)
    }

    // An agent can't grant itself consent: a change made while an agent's request or its input is
    // handled (the agent folders in force) is refused and leaves the saved setting as it was;
    // the person's own Preferences change it.
    #[test]
    fn only_the_person_can_turn_on_connect_agents() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-agents-consent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = app(&dir);
        let mut on = app.agents_page_state().unwrap().0;
        on.connect_agents = true;
        on.settings.control_port = 7878;
        let before = consent(&app, &dir);
        let refused = agent_scope::confine(Some(&agent_scope::deny_all()), || app.set_agent_settings(on.clone()));
        assert!(refused.is_err(), "an agent's request may not set its own consent");
        assert_eq!(consent(&app, &dir), before, "and nothing changed, in the window or on disk");
        assert!(!app.agents.as_ref().unwrap().allowed(), "agents stay out");
        app.set_agent_settings(on).unwrap();
        assert!(app.agents.as_ref().unwrap().allowed() && consent(&app, &dir) != before, "the person's own change lets them in");
        assert_eq!(read_prefs(&dir), app.agents.as_ref().unwrap().prefs(), "saved as the window holds it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn access_changes_keep_the_old_guard_for_the_already_fired_command_batch() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        let ctx = egui::Context::default();
        PdfCraftApp::install_runtime(&ctx);
        let mut prefs = app.agents_page_state().unwrap().0;
        prefs.connect_agents = true;
        app.set_agent_settings(prefs.clone()).unwrap();
        sync(&mut app, &ctx);
        assert!(app.control.is_some());

        let old_guard = app.agent_guard.clone().unwrap();
        app.hold_agent_input(old_guard.clone());
        prefs.connect_agents = false;
        app.set_agent_settings(prefs).unwrap();
        sync(&mut app, &ctx);
        assert!(app.agent_scope().is_some(), "the cancellation release still has its original guard");

        let commands = app.take_agent_command_guard().expect("the already fired batch is still confined");
        assert!(std::sync::Arc::ptr_eq(&commands, &old_guard));
        assert!(app.retired_agent_command_guard.is_none(), "the retired batch guard is drained once");
        assert!(app.take_agent_command_guard().is_some(), "release input remains confined until it settles");
    }

    #[test]
    fn the_raw_input_hook_retires_old_agent_input_after_access_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        let ctx = egui::Context::default();
        PdfCraftApp::install_runtime(&ctx);
        let mut prefs = app.agents_page_state().unwrap().0;
        prefs.connect_agents = true;
        prefs.settings.read_root = dir.path().to_string_lossy().into_owned();
        app.set_agent_settings(prefs.clone()).unwrap();
        sync(&mut app, &ctx);
        assert!(app.control.is_some());

        let host = WindowHost::of(&ctx);
        let mut folder_change = prefs.clone();
        folder_change.settings.read_root = dir.path().join("new").to_string_lossy().into_owned();
        let mut disconnect = folder_change.clone();
        disconnect.connect_agents = false;
        for changed in [folder_change, disconnect] {
            host.inject_text(egui::ViewportId::ROOT, "sample");
            app.hold_agent_input(app.agent_guard.clone().expect("active guard"));
            assert!(!host.injected_idle());
            app.set_agent_settings(changed).unwrap();

            let event = egui::Event::Text("physical text".into());
            let mut raw = egui::RawInput { events: vec![event.clone()], ..Default::default() };
            eframe::App::raw_input_hook(&mut app, &ctx, &mut raw);
            assert!(host.injected_idle(), "pending synthetic input was cancelled before delivery");
            assert!(app.agent_scope().is_some(), "authority remains through cancellation and release");
            assert_eq!(raw.events, [event], "the user's raw input is preserved");
        }
        assert!(app.control.is_none());
    }
}
