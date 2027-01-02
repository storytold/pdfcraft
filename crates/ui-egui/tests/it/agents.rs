//! Agents in the open window: the ArtCraft Launcher's switch starts and stops the window's control
//! server for agents, and an agent's requests reach only the agent folders.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use craft::automation::agents::{AgentSettings, AgentSwitch, TOKEN_FILE, probe, read_connection};
use craft::automation::client::ControlClient;
use craft::host::{Host, ScriptedFiles};
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::agent_scope::Guard;
use pdfcraft_ui_egui::agents::{Agents, GuardFn};
use pdfcraft_ui_egui::confined_files::ConfinedFiles;
use serde_json::{Value, json};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-agents-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Paths below the folders `guard_for` is given are allowed; a stand-in for the automation roots
/// the desktop app passes.
fn prefix_guards() -> GuardFn {
    Box::new(|folders| {
        let (read, write) = (folders.read.clone(), folders.write.clone());
        let guard: Guard = Arc::new(move |path: &Path, use_| {
            let folder = match use_ {
                pdfcraft_ui_egui::agent_scope::FileUse::Read => read.as_ref(),
                pdfcraft_ui_egui::agent_scope::FileUse::Write => write.as_ref(),
            };
            match folder {
                Some(folder) if path.starts_with(folder) => Ok(()),
                _ => Err(format!("outside the agent folders: {}", path.display())),
            }
        });
        Ok(guard)
    })
}

/// A window whose agents link follows `switch`, with its settings in `dir` and `folder` as the
/// agent folder.
fn window(dir: &Path, folder: &Path, switch: Arc<AtomicBool>) -> Harness<'static, PdfCraftApp> {
    let (dir, folder) = (dir.to_path_buf(), folder.to_path_buf());
    Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let files = Arc::new(ConfinedFiles::new(Arc::new(ScriptedFiles::default())));
        let host = Host::builder(crate::control::info()).files(files).build();
        let mut app = PdfCraftApp::with_host(Arc::new(host), crate::control::services());
        let watched = switch.clone();
        let switch = AgentSwitch::watch_with(
            true,
            move || watched.load(Ordering::SeqCst),
            || {
                std::thread::sleep(Duration::from_millis(10));
                true
            },
            || {},
        );
        let mut settings = AgentSettings::default();
        settings.read_root = folder.to_string_lossy().into_owned();
        settings.write_root = folder.to_string_lossy().into_owned();
        let save = Box::new(|_: &pdfcraft_ui_egui::agents::AgentPrefs| Ok(()));
        app.with_agents(Agents::new(dir, "PdfCraft test".into(), switch, settings, save, prefix_guards()));
        app
    })
}

/// Runs frames until `ready` holds (at most 30 s).
fn frames_until(h: &mut Harness<'static, PdfCraftApp>, mut ready: impl FnMut() -> bool) -> bool {
    crate::support::step_until(h, |_| ready())
}

/// One request from an agent's client on another thread, answered while the window runs frames.
fn agent_call(
    h: &mut Harness<'static, PdfCraftApp>,
    client: &Arc<std::sync::Mutex<ControlClient>>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let (tx, rx) = mpsc::channel();
    let (client, method) = (client.clone(), method.to_owned());
    std::thread::spawn(move || {
        let _ = tx.send(client.lock().unwrap().call(&method, params));
    });
    let mut reply = None;
    assert!(frames_until(h, || {
        reply = rx.try_recv().ok();
        reply.is_some()
    }));
    reply.unwrap()
}

/// The agent's client for the window `dir` publishes.
fn connect(dir: &Path) -> Arc<std::sync::Mutex<ControlClient>> {
    let connection = read_connection(dir).unwrap().expect("the window published its connection");
    let token = std::fs::read_to_string(dir.join(TOKEN_FILE)).unwrap();
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], connection.port));
    Arc::new(std::sync::Mutex::new(ControlClient::connect(addr, token.trim()).unwrap()))
}

// What an agent types into Preferences › Translate would send documents' text to its address once the person
// applies something else, so it never gets that far.
#[test]
fn an_agent_can_not_leave_a_translation_address_for_the_person_to_apply() {
    use crate::preferences::{click, type_into};
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable as _;
    let base = temp("translate");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&folder).unwrap();
    let mut h = window(&dir, &folder, Arc::new(AtomicBool::new(true)));
    assert!(frames_until(&mut h, || read_connection(&dir).ok().flatten().is_some()));
    let client = connect(&dir);
    let address = |h: &Harness<'static, PdfCraftApp>| h.get_by_role_and_label(Role::TextInput, "Address").value().unwrap_or_default();
    let open = |h: &mut Harness<'static, PdfCraftApp>| {
        h.state_mut().open_preferences();
        h.run_steps(4);
        click(h, "Translate");
    };

    open(&mut h);
    let before = address(&h);
    let field = agent_call(&mut h, &client, "ui.inspect", json!({"query": "Address", "role": "TextInput"})).unwrap();
    agent_call(&mut h, &client, "ui.focus", json!({"id": field["widgets"][0]["id"]})).unwrap();
    agent_call(&mut h, &client, "ui.type", json!({"text": "http://192.0.2.1"})).unwrap();
    h.run_steps(5);
    click(&mut h, "Fill & Sign");
    click(&mut h, "OK");
    open(&mut h);
    assert_eq!(address(&h), before, "the person never chose the agent's address");

    type_into(&mut h, "Address", "http://localhost:1234");
    click(&mut h, "OK");
    open(&mut h);
    assert_eq!(address(&h), "http://localhost:1234", "the person's own edit is taken");
    let _ = std::fs::remove_dir_all(base);
}

// The launcher's switch on: the window listens and publishes where; off: it stops and the
// connection file goes, so `pdfcraft-cli mcp` finds no window.
#[test]
fn the_switch_starts_and_stops_the_window_for_agents() {
    let base = temp("switch");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&folder).unwrap();
    let switch = Arc::new(AtomicBool::new(false));
    let mut h = window(&dir, &folder, switch.clone());
    h.run_steps(3);
    assert!(read_connection(&dir).unwrap().is_none(), "nothing is published while the switch is off");

    switch.store(true, Ordering::SeqCst);
    assert!(frames_until(&mut h, || read_connection(&dir).ok().flatten().is_some()), "the window publishes once the switch is on");
    let client = connect(&dir);
    let state = agent_call(&mut h, &client, "ui.state", json!({})).unwrap();
    assert_eq!(state["agents"]["allowed"], true);
    let port = read_connection(&dir).unwrap().unwrap().port;

    switch.store(false, Ordering::SeqCst);
    assert!(frames_until(&mut h, || read_connection(&dir).ok().flatten().is_none()), "the connection file goes when the switch turns off");
    assert!(!probe(port, Duration::from_millis(300)), "and nothing listens on its port");
    let _ = std::fs::remove_dir_all(base);
}

// An agent opens files only from the agent folder.
#[test]
fn agent_requests_stay_in_the_agent_folders() {
    let base = temp("folders");
    let (dir, folder, outside) = (base.join("settings"), base.join("agents"), base.join("elsewhere"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    let mut h = window(&dir, &folder, Arc::new(AtomicBool::new(true)));
    assert!(frames_until(&mut h, || read_connection(&dir).ok().flatten().is_some()));
    let client = connect(&dir);

    let secret = outside.join("secret.pdf").to_string_lossy().into_owned();
    let refused = agent_call(&mut h, &client, "ui.open", json!({"path": secret})).unwrap_err();
    assert!(refused.contains("outside the agent folders"), "{refused}");
    assert!(h.state().views.is_empty(), "nothing opened");
    let _ = std::fs::remove_dir_all(base);
}

// A request bound to the agent folders it was checked against runs only while they are still the
// window's folders, so a Preferences change while it is on its way can't widen it.
#[test]
fn a_bound_request_runs_only_under_the_folders_it_was_checked_against() {
    let base = temp("bound");
    let (dir, folder, other) = (base.join("settings"), base.join("agents"), base.join("other"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let mut h = window(&dir, &folder, Arc::new(AtomicBool::new(true)));
    assert!(frames_until(&mut h, || read_connection(&dir).ok().flatten().is_some()));
    let client = connect(&dir);
    let bound = |folders: &Path| {
        let path = folders.to_string_lossy().into_owned();
        json!({"method": "ui.state", "params": {}, "folders": {"read": path, "write": path}})
    };

    let state = agent_call(&mut h, &client, "agents.call", bound(&folder)).unwrap();
    assert_eq!(state["agents"]["allowed"], true, "the checked folders hold: it ran");
    let refused = agent_call(&mut h, &client, "agents.call", bound(&other)).unwrap_err();
    assert!(refused.contains("changed"), "{refused}");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn control_requests_cannot_queue_file_picker_answers() {
    let base = temp("picker");
    let (dir, folder) = (base.join("settings"), base.join("agents"));
    std::fs::create_dir_all(&folder).unwrap();
    let mut h = window(&dir, &folder, Arc::new(AtomicBool::new(true)));
    assert!(frames_until(&mut h, || read_connection(&dir).ok().flatten().is_some()));
    let client = connect(&dir);
    let path = folder.to_string_lossy().into_owned();
    let cancel = json!({"cancel": true});
    let bound = json!({"method": "ui.pick", "params": cancel, "folders": {"read": path, "write": path}});

    for (method, params) in [("ui.pick", cancel), ("agents.call", bound)] {
        let refused = agent_call(&mut h, &client, method, params).unwrap_err();
        assert!(refused.contains("picker answers cannot be queued"), "{refused}");
    }
    let _ = std::fs::remove_dir_all(base);
}
