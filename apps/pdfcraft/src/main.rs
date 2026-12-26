//! PdfCraft desktop app.
//!
//! Usage: `pdfcraft [options] [files…]` (`-h` / `--help` prints a short version of this, [`USAGE`]).
//! `--two-paged` opens each command-line PDF in noncontinuous two-page view, without changing defaults.
//! An explicit `--layout` takes precedence for the active document, regardless of argument order.
//! `--create-images [images…]` stages the images in one PDF and asks for the page DPI.
//!
//! View options (applied after the files open; also the seed of the UI control channel):
//! `--page N  --zoom 150  --layout single|continuous|two-up|two-page  --continuous on|off  --panel comments|bookmarks|pages|fields|layers|attachments|none
//!  --theme light|dark|system  --language auto|<code>  --mode all|read|edit|convert|sign  --tool <catalogue id>  --left open|closed
//!  --organize on  --fields on  --dialog properties|shortcuts|about  --palette <query>  --home on
//!  --cover on|off  --default-layout single|continuous|two-up|two-page  --default-continuous on|off  --default-zoom fit-width|fit-page|<percent>  --always-default-view on|off
//!  --page-gaps on|off  --default-page-gaps on|off  --recent-files 0..50
//!  --combine-view grid|list  --combine-zoom 60..200`
//! `--combine files…` adds the files to the Combine files tab (File Explorer's "Combine files in
//! PdfCraft", #585; its files arrive one process per file, so their order is not guaranteed there,
//! unlike `--combine a b c`, which lists them as given), of the PdfCraft already running when there is one (Windows and Linux; macOS has
//! no single-instance socket, so there a second `--combine` opens a window of its own).
//!
//! `--new-window` opens a window of its own. Without it, on Windows, a launch that only names files
//! hands them to the PdfCraft already running, where they open as tabs (`single_instance`).
//!
//! `--control <PORT>` enables the UI control channel (off by default): the app listens on
//! 127.0.0.1:<PORT> (`0` picks a free one) and asks for the token `--control-token <TOKEN>` or
//! `--control-token-file <FILE>` gives (or `PDFCRAFT_CONTROL_PORT`, `PDFCRAFT_CONTROL_TOKEN`,
//! `PDFCRAFT_CONTROL_TOKEN_FILE`). The app doesn't start if it can't listen; once it listens it
//! prints `pdfcraft: control server listening on 127.0.0.1:<PORT>` to standard error.
//! Agents then drive it with `pdfcraft-cli ui …`.
//!
// PLAN: apps/pdfcraft/Cargo.toml needs `craft = { workspace = true, features = ["automation", "window", "platform", "settings", "host", "ui"] }`; the manifest is not in this set's Files table.
// PLAN: forms-02's `reorder_keys` wiring names no signature this set can call; its owner wires it here.

// Release builds on Windows are GUI-subsystem programs, so launching the app doesn't open a console
// window next to it (#57). `--version` and diagnostics then go nowhere when started from a terminal
// (std ignores the missing console handles, so nothing fails); debug builds keep the console.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::cell::Cell;
use std::rc::Rc;

use pdfcraft_ui_egui::PdfCraftApp;

#[cfg(target_os = "macos")]
mod apple_events;
#[cfg(test)]
mod build_channel;
mod build_flavor;
mod compatibility_frame;
mod compositor_gpu;
#[cfg(target_os = "windows")]
mod desktop_monitors;
mod launch_profile;
mod nightly_session;
mod process_identity;
mod profile_root;
mod reopen;
mod single_instance;
#[cfg(target_os = "windows")]
mod soft;
mod startup;
#[cfg(target_os = "windows")]
mod window_frame;
#[cfg(target_os = "windows")]
mod window_placement;
#[cfg(target_os = "windows")]
mod window_raise;
#[cfg(test)]
#[path = "windows_manifest.rs"]
mod windows_manifest;

/// Freedesktop app id: the `.desktop` file name and the hicolor icon name.
const APP_ID: &str = "ai.storyteller.pdfcraft";
const NIGHTLY_APP_ID: &str = "ai.storyteller.pdfcraft.nightly";

/// The app icon (assets/app-icon/README.md). macOS gets the version on Apple's icon grid, with a
/// transparent margin; Windows and Linux get the full-bleed tile.
#[cfg(target_os = "macos")]
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/pdfcraft-1024.png");
#[cfg(not(target_os = "macos"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.pdfcraft.png");

#[cfg(target_os = "macos")]
const NIGHTLY_APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/pdfcraft-nightly-1024.png");
#[cfg(not(target_os = "macos"))]
const NIGHTLY_APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/pdfcraft-nightly.png");

fn is_nightly() -> bool {
    launch_profile::current().is_nightly()
}

fn app_id() -> &'static str {
    if is_nightly() { NIGHTLY_APP_ID } else { APP_ID }
}

fn app_title() -> &'static str {
    if is_nightly() { "PdfCraft Nightly" } else { "PdfCraft" }
}

fn app_icon_png() -> &'static [u8] {
    if is_nightly() { NIGHTLY_APP_ICON_PNG } else { APP_ICON_PNG }
}

fn built_version() -> &'static str {
    env!("PDFCRAFT_BUILT_VERSION")
}

fn nightly_version_line() -> String {
    format!("PdfCraft {} (nightly-v1)", built_version())
}

fn initialize_nightly_process_identity() -> Result<(), String> {
    process_identity::initialize(build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1, NIGHTLY_APP_ID)
}

fn refusal_dialog(flavor: build_flavor::BuildFlavor, desktop_session: bool, macos: bool) -> bool {
    build_flavor::needs_native_error(flavor, desktop_session) && !macos
}

fn report_launch_profile_error(error: &str) {
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("PdfCraft launch profile: {error}\n"));
    let desktop_session = cfg!(windows)
        || cfg!(target_os = "macos")
        || (cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].into_iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())));
    if refusal_dialog(build_flavor::COMPILED, desktop_session, cfg!(target_os = "macos")) {
        if let Err(err) = initialize_nightly_process_identity() {
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("PdfCraft launch profile: {err}\n"));
            return;
        }
        let _ = rfd::MessageDialog::new()
            .set_title("PdfCraft Nightly")
            .set_description(error)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

/// Select the immutable launch profile before logging, updates, fonts or saved state, and answer
/// the version query before any of that: `None` means the query has been answered.
fn prepare_launch() -> Option<Vec<std::ffi::OsString>> {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && build_flavor::version_query(&argv) {
        let _ = std::io::Write::write_fmt(&mut std::io::stdout().lock(), format_args!("{}\n", nightly_version_line()));
        return None;
    }
    let early = launch_profile::prepare(build_flavor::COMPILED, argv).unwrap_or_else(|error| {
        report_launch_profile_error(&error.to_string());
        std::process::exit(2)
    });
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && early.is_version_query() {
        let _ = std::io::Write::write_fmt(&mut std::io::stdout().lock(), format_args!("{}\n", nightly_version_line()));
        return None;
    }
    if let Err(error) = initialize_nightly_process_identity() {
        report_launch_profile_error(&error);
        std::process::exit(2);
    }
    if let Some(root) = early.profile.root()
        && let Err(error) = pdfcraft_ui_egui::settings::install_nightly_profile_root(root.to_path_buf())
    {
        report_launch_profile_error(&error);
        std::process::exit(2);
    }
    Some(early.passthrough_args)
}

/// What `-h` / `--help` prints (#4076): a hint, not the full option list (that is this file's
/// doc comment and the README). Scripts want `pdfcraft-cli`, which never opens a window.
const USAGE: &str = "\
Usage: pdfcraft [options] [files…]

Opens the files in the PdfCraft desktop app.

Options:
  --two-paged                 open command-line PDFs in noncontinuous two-page view
  --new-window                open a window of its own instead of passing the files to a running PdfCraft
  --create-images [images…]   put the images in one PDF and ask for the page DPI
  --combine files…            add the files to the Combine files tab, of a running PdfCraft if there is one (not on macOS);
                              every argument after it is a file
  --control <PORT>            enable the UI control channel on 127.0.0.1:<PORT> (0: a free port, printed on stderr)
  --control-token-file <FILE> the control channel's token, from FILE (or --control-token <TOKEN>)
  --page N, --zoom 150, --layout continuous, --theme dark, …
                              view settings applied once the files are open
  -h, --help                  print this and exit
  --version                   print the version and exit

To inspect, convert or edit PDFs from a script, use pdfcraft-cli (pdfcraft-cli --help).";

/// Print `text` for `--help` and `--version`. `println!` would panic on a full or closed
/// standard output; this exits normally instead.
fn print_and_exit(text: &str) -> eframe::Result {
    use std::io::Write;
    let _ = writeln!(std::io::stdout().lock(), "{text}");
    Ok(())
}

// PLAN: assumed pdfcraft_ui_egui::settings::{resolution() -> &'static craft::settings::Resolved (the portable_dir() resolution), open() -> Store, dictionary_dir() -> Option<PathBuf>} (pdf-shell-w9).
/// The preferences folder (`app.ron`, docs/development.md), as the settings resolution chose it:
/// `PdfCraftData` beside the executable in portable mode (#157), else the platform's folder.
fn settings_dir() -> Option<std::path::PathBuf> {
    pdfcraft_ui_egui::settings::resolution().dir.clone()
}

/// Agents in the open window (`pdfcraft_ui_egui::agents`): while the person lets agents use
/// PdfCraft (its own *Let AI agents use this window* setting, or the ArtCraft Launcher's switch with the suite's
/// `AI-MCP` flag), the window serves agents on loopback and publishes the connection in its
/// settings folder `dir`, where `pdfcraft-cli mcp` finds it. A connection file a crashed run left
/// is removed first. With `--control` (`launched`: the port it listens on) that channel serves the
/// whole run and the link stays off.
fn agents_link(ctx: &egui::Context, dir: std::path::PathBuf, launched: Option<Option<u16>>) -> pdfcraft_ui_egui::agents::Agents {
    use craft::automation::agents::{AgentSwitch, remove_stale_connection};
    use pdfcraft_automation::file_access::{Access, AutomationRoots};
    use pdfcraft_ui_egui::agent_scope::{self, FileUse, Guard};
    use pdfcraft_ui_egui::agents::{Agents, GuardFn, LAUNCHER_APP_ID, SaveFn, read_prefs, write_settings};
    remove_stale_connection(&dir);
    let switch = AgentSwitch::watch(LAUNCHER_APP_ID, {
        let ctx = ctx.clone();
        move || ctx.request_repaint()
    });
    let save_dir = dir.clone();
    let save: SaveFn = Box::new(move |settings| {
        write_settings(&save_dir, settings).map_err(|e| format!("couldn't save the agent settings in {}: {e}", save_dir.display()))
    });
    // The same folder rules as `pdfcraft-cli mcp --automation-read-root/--automation-write-root`.
    let guard_for: GuardFn = Box::new(|folders| {
        let Some(roots) = AutomationRoots::new(folders.read.as_deref(), folders.write.as_deref())? else { return Ok(agent_scope::deny_all()) };
        let guard: Guard = std::sync::Arc::new(move |path: &std::path::Path, use_| {
            let access = match use_ {
                FileUse::Read => Access::Read,
                FileUse::Write => Access::Write,
            };
            roots.check_path(&path.to_string_lossy(), path, access)
        });
        Ok(guard)
    });
    let version = format!("PdfCraft {}", env!("CARGO_PKG_VERSION"));
    let agents = Agents::new(dir.clone(), version, switch, read_prefs(&dir), save, guard_for);
    match launched {
        Some(port) => agents.launched_with_control(port),
        None => agents,
    }
}

/// Whether settings, logs and recovery live beside the executable (#157).
fn portable() -> bool {
    pdfcraft_ui_egui::settings::resolution().rule == craft::settings::Rule::Portable
}

/// Move the settings and crash-recovery folders of the app's former name, PrintCraft, to the new
/// name once, so an upgrade keeps recent files, preferences and unsaved work. Best effort: a
/// folder is left alone when the new one already exists or the move fails. A portable copy leaves
/// the per-user folders alone.
fn migrate_legacy_folders() {
    if is_nightly() || portable() {
        return;
    }
    let mut moves = vec![(eframe::storage_dir("PrintCraft"), eframe::storage_dir("PdfCraft"))];
    // Recovery lives in the settings folder except on Windows, where it is under %LOCALAPPDATA%.
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
        moves.push((local.as_ref().map(|d| d.join("PrintCraft")), local.map(|d| d.join("PdfCraft"))));
    }
    for (old, new) in moves {
        let (Some(old), Some(new)) = (old, new) else { continue };
        if !old.is_dir() || new.exists() {
            continue;
        }
        if let Some(parent) = new.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            log::warn!("could not create {}: {error}", parent.display());
        }
        match std::fs::rename(&old, &new) {
            Ok(()) => log::info!("moved {} to {}", old.display(), new.display()),
            Err(e) => log::warn!("moving {} to {}: {e}", old.display(), new.display()),
        }
    }
}

/// An argument as text. `std::env::args` panics on one that isn't UTF-8, which a Latin-1 or
/// Shift-JIS file name on Linux is. The app opens paths as `str`, so such a name can't be opened:
/// it is logged and becomes `Err` with its name as far as it can be shown, keeping its place so a
/// flag's value never shifts onto the next argument (`--control <name> report.pdf` must not make
/// the PDF the control file). The caller reports it in the window once the app exists.
fn text_arg(arg: std::ffi::OsString) -> Result<String, String> {
    arg.into_string().map_err(|bad| {
        let shown = bad.to_string_lossy().into_owned();
        log::warn!("skipping the argument `{shown}`: it is not UTF-8, so PdfCraft can't use it");
        shown
    })
}

/// Some programs start the PDF reader with the path unquoted (`pdfcraft.exe P:\Docs\01 Contract.PDF`),
/// so a path with spaces arrives split into several arguments (Acrobat accepts this). When an
/// argument names no file but it and the ones after it, joined with one space, do, rejoin them
/// (the longest such run). Anything else is kept as given. Runs of several spaces can't be recovered: the split has lost them.
fn rejoin_split_paths(args: Vec<String>, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while let Some(first) = args.get(i) {
        if exists(first) {
            out.push(first.clone());
            i += 1;
            continue;
        }
        // The longest run starting here that names a file; capped so a long list stays cheap.
        let end = (i + 2..=args.len().min(i + 32)).rev().find(|&j| args.get(i..j).is_some_and(|run| exists(&run.join(" "))));
        match end.and_then(|j| Some((j, args.get(i..j)?.join(" ")))) {
            Some((j, joined)) => {
                out.push(joined);
                i = j;
            }
            None => {
                out.push(first.clone());
                i += 1;
            }
        }
    }
    out
}

fn main() -> eframe::Result {
    // Before anything uses aws-lc: an `OPENSSL_ia32cap` naming a CPU feature this processor lacks
    // would stop it, so PdfCraft runs again without it (#2916, `crypto_env`).
    if let Some(code) = pdfcraft_platform::crypto_env::run_without_cpu_override() {
        std::process::exit(code);
    }
    // aws-lc detects the CPU's features here, where it used to before `main` (`init_crypto`).
    pdfcraft_engine::sign::init_crypto();
    let Some(raw_args) = prepare_launch() else { return Ok(()) };
    // Windows: the update helper is a copy of this program started with `--finish-update`.
    #[cfg(windows)]
    if !is_nightly()
        && let Some(result) = craft_update::self_update::finish(&pdfcraft_ui_egui::UPDATE_APP, &raw_args)
    {
        std::process::exit(i32::from(result.is_err()));
    }
    // First, so the panic hook and every start-up warning are recorded.
    let logger = craft::platform::logs::install(craft::platform::logs::LogNames::new("pdfcraft"));
    if let Some(value) = pdfcraft_platform::crypto_env::dropped() {
        let name = pdfcraft_platform::crypto_env::IA32CAP;
        log::warn!("{name} was set to {value}; PdfCraft started again without it (aws-lc stops on a CPU feature the processor lacks)");
    }
    // Last-resort guard (app-agents.md rule 13): commands, edits, opens and saves catch panics and report
    // them; this hook logs every panic, caught or not, with a backtrace when RUST_BACKTRACE is set.
    std::panic::set_hook(Box::new(|info| {
        let trace = std::backtrace::Backtrace::capture();
        let report = if trace.status() == std::backtrace::BacktraceStatus::Captured {
            format!("internal error: {info}\n{trace}")
        } else {
            format!("internal error: {info}")
        };
        // Standard error and the log file; standard error alone when RUST_LOG turned errors off.
        if log::log_enabled!(log::Level::Error) {
            log::error!("{report}");
        } else {
            // `eprintln!` panics on a broken stderr pipe, and a panic inside the panic hook aborts.
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("pdfcraft: {report}\n"));
        }
    }));
    let mut startup = startup::Arguments::parse_for_profile(raw_args.into_iter().map(text_arg), is_nightly());
    if startup.version {
        return print_and_exit(&format!("pdfcraft {}", pdfcraft_engine::build_info::version()));
    }
    if startup.help {
        return print_and_exit(USAGE);
    }
    // Like a control channel that can't be published (`open_control_channel`): `--control` was
    // asked for, so starting without it would leave a script waiting for a file that never comes,
    // and the launch could even be handed to a running PdfCraft. After the version and help
    // answers, so those still work.
    if let Some((flag, name)) = startup.control_unusable.take() {
        let message = format!("{flag} {name}: the value is not UTF-8, so PdfCraft can't use it");
        log::error!("{message}");
        return Err(eframe::Error::AppCreation(message.into()));
    }
    startup.files = rejoin_split_paths(startup.files, |p| std::path::Path::new(p).is_file());
    let may_hand_off = startup.may_hand_off();
    let startup::Arguments { files, options, control_port, control_token, control_token_file, create_images, combine, two_paged, skipped, .. } =
        startup;
    // A bad control configuration stops the launch before any window opens.
    // Nightly disables the control server so inherited stable env vars cannot open one.
    let control = if is_nightly() {
        None
    } else {
        match control_options(control_port, control_token, control_token_file) {
            Ok(control) => control,
            Err(message) => usage_error(&message),
        }
    };
    migrate_legacy_folders();
    // The log file stays in the data folder; opened after the arguments (so `--version` leaves
    // no file behind) and after the PrintCraft migration (which a fresh folder would block).
    // Records logged until now are written to it first.
    let data_dir = if let Some(root) = launch_profile::current().root() {
        Some(root.to_path_buf())
    } else if portable() {
        settings_dir()
    } else {
        eframe::storage_dir("PdfCraft")
    };
    if let (Some(logger), Some(dir)) = (logger, data_dir) {
        match logger.attach_dir(&dir.join("logs")) {
            Ok(path) => log::info!("{} {}, log file {}", app_title(), built_version(), path.display()),
            // Standard error only by now (`attach_dir` gave up on the file); unlike `eprintln!`, never panics.
            Err(e) => log::warn!("no log file: {e}"),
        }
    }
    // Windows, Linux and the BSDs: a launch that only names files (an Outlook attachment, an
    // Explorer double-click, a file manager or `xdg-open`) hands them to the PdfCraft already
    // running and exits (#282, #317, #1726). Any option means the caller wants this launch's own
    // window.
    // Absolute for this instance too: links relative to a document resolve against its folder,
    // never the working directory.
    let startup_time = std::time::Instant::now();
    startup_stage(startup_time, "claiming application instance");
    let files = single_instance::absolute(&files);
    let instance = match single_instance::claim(&files, may_hand_off, combine, launch_profile::current().root()) {
        single_instance::Claim::HandedOff => return Ok(()),
        single_instance::Claim::Primary(server) => Some(server),
        single_instance::Claim::Alone => None,
    };
    let (nightly_watch, previous_unclean) =
        match nightly_session::Session::begin_with_health(launch_profile::current().root(), built_version(), option_env!("PDFCRAFT_BUILD_SHA")) {
            Ok((watch, unavailable)) => {
                if unavailable {
                    log::warn!("another PdfCraft Nightly holds this profile's session lease; this window keeps no health record");
                }
                let unclean = watch.as_ref().is_some_and(nightly_session::Session::previous_unclean);
                (std::sync::Arc::new(std::sync::Mutex::new(watch)), unclean)
            }
            Err(error) => {
                log::warn!("Nightly session state: {error}");
                (std::sync::Arc::new(std::sync::Mutex::new(None)), false)
            }
        };
    if previous_unclean {
        log::warn!("the previous PdfCraft Nightly ended without finishing its session record");
    }
    // Who draws the window frame: the platform and Preferences ▸ Use system title bar decide,
    // unless `PDFCRAFT_TITLEBAR` overrides them. The store is read here and opened again by the
    // app (each window attempt opens its own: the OpenGL retry runs the creator again).
    // The interface language is read the same way, for the fonts the runtime installs with.
    startup_stage(startup_time, "reading startup preferences");
    let (title_bar, saved_lang) = {
        let settings = pdfcraft_ui_egui::settings::open();
        let saved = settings.get();
        let title_bar = saved.layout.system_title_bar.map_or(Default::default(), |on| {
            if on { craft::window::policy::TitleBarPref::System } else { craft::window::policy::TitleBarPref::Integrated }
        });
        (title_bar, saved.behavior.language.clone())
    };
    let lang = startup_lang(saved_lang.as_deref(), &options);
    let choice = renderer_choice(std::env::var("PDFCRAFT_RENDERER").ok().as_deref());
    // Over Remote Desktop with no graphics processor behind it, the window is drawn here and only
    // what changed is sent (src/soft). Decided before any window exists: the system gives a
    // process one event loop, so there is no starting again with another renderer afterwards.
    #[cfg(target_os = "windows")]
    let software = draws_in_software(choice, remote_session(), has_graphics_processor);
    #[cfg(not(target_os = "windows"))]
    let software = false;
    let first = if choice == RendererChoice::Gl { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu };
    let windows_build = compatibility_frame::windows_build();
    let frame_for = |renderer| compatibility_frame::frame_for(windows_build, renderer, title_bar, craft::window::policy::Backend::from_env());
    let (frame, requires_native_frame) = frame_for(first);
    let mut launch = Launch {
        startup_time,
        files,
        options,
        control,
        create_images,
        combine,
        skipped,
        frame,
        requires_native_frame,
        lang,
        two_paged,
        nightly_watch: nightly_watch.clone(),
        software,
    };
    // Finder, Open With and the Dock deliver files as Apple events, not arguments; catch the one
    // that launched us as well as later ones. Lives until the event loop returns.
    #[cfg(target_os = "macos")]
    let apple_events = apple_events::AppleEvents::install();
    // Set once the app is created, which is after the renderer has started.
    let started = Rc::new(Cell::new(false));
    // Over Remote Desktop with no graphics processor behind it, the window is drawn here and only
    // what changed is sent (src/soft). Decided before any window exists: the system gives a
    // process one event loop, so there is no starting again with another renderer afterwards.
    #[cfg(target_os = "windows")]
    if launch.software {
        startup_stage(startup_time, "initializing the software renderer");
        let result = run_in_software(launch, Rc::clone(&started), instance.as_ref());
        nightly_session::finish_once(&nightly_watch, started.get());
        return result;
    }
    startup_stage(startup_time, if choice == RendererChoice::Gl { "initializing OpenGL" } else { "initializing wgpu" });
    let result = eframe::run_native(
        app_title(),
        native_options(launch.integrated(), first),
        app_creator(
            launch.clone(),
            Rc::clone(&started),
            instance.as_ref(),
            #[cfg(target_os = "windows")]
            None,
            #[cfg(target_os = "macos")]
            &apple_events,
        ),
    );
    let final_result = match result {
        // Only a renderer that couldn't start: without a window or display at all, OpenGL can't
        // help either, and winit's own error says more.
        Err(e @ eframe::Error::Wgpu(_)) if retry_with_gl(choice, started.get()) => {
            // Old or unusual GPUs and drivers (#461, #435, #392) can't give wgpu a device; OpenGL
            // usually still works there, so that's better than quitting.
            log::error!("the GPU renderer (wgpu) didn't start: {e}. Starting with OpenGL instead; set PDFCRAFT_RENDERER=gl to skip wgpu.");
            (launch.frame, launch.requires_native_frame) = frame_for(eframe::Renderer::Glow);
            startup_stage(startup_time, "retrying with OpenGL");
            eframe::run_native(
                app_title(),
                native_options(launch.integrated(), eframe::Renderer::Glow),
                app_creator(
                    launch,
                    Rc::clone(&started),
                    instance.as_ref(),
                    #[cfg(target_os = "windows")]
                    None,
                    #[cfg(target_os = "macos")]
                    &apple_events,
                ),
            )
        }
        other => other,
    };
    nightly_session::finish_once(&nightly_watch, started.get());
    final_result
}

fn startup_stage(start: std::time::Instant, stage: &str) {
    log::info!(target: "pdfcraft::startup", "+{} ms: {stage}", start.elapsed().as_millis());
}

/// Which renderer to start with, from `PDFCRAFT_RENDERER`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RendererChoice {
    /// wgpu, then OpenGL if wgpu can't start (unset, or anything unrecognised).
    Auto,
    /// wgpu only (`wgpu`): a failure is reported, not worked around.
    Wgpu,
    /// OpenGL only (`gl`, `opengl` or `glow`): for drivers where wgpu starts but misbehaves.
    Gl,
    /// Drawn on the processor (`software`, `soft` or `cpu`, on Windows; elsewhere those mean
    /// `Auto`): no graphics driver is loaded at all.
    Software,
}

fn renderer_choice(value: Option<&str>) -> RendererChoice {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("wgpu") => RendererChoice::Wgpu,
        Some("gl" | "opengl" | "glow") => RendererChoice::Gl,
        // Only Windows has the software renderer; elsewhere these stay unrecognised, so wgpu keeps
        // its fallback to OpenGL.
        Some("software" | "soft" | "cpu") if cfg!(target_os = "windows") => RendererChoice::Software,
        _ => RendererChoice::Auto,
    }
}

/// The control server's port and token from `--control <PORT>`, `--control-token`,
/// `--control-token-file` and their `PDFCRAFT_CONTROL_*` variables; `None` leaves the server off.
/// A port needs a token or a token file, so the token is never printed (AGENTS.md §3).
fn control_options(port: Option<String>, token: Option<String>, token_file: Option<String>) -> Result<Option<(u16, String)>, String> {
    use craft::automation::args::{ControlOptions, EnvNames, FlagNames, OptionsError, Source, Sources, control_port};
    let names = EnvNames::for_app("PDFCRAFT");
    let flags = FlagNames::default();
    let port = match port {
        Some(value) => Some(control_port(&value).map_err(|_| OptionsError::NotAPort { value, shown: format!("{} <PORT>", flags.port) }.to_string())?),
        None => None,
    };
    let given = ControlOptions {
        sources: Sources {
            port: port.map(|_| Source::Flag),
            token: token.as_ref().map(|_| Source::Flag),
            token_file: token_file.as_ref().map(|_| Source::Flag),
        },
        port,
        token,
        token_file: token_file.map(std::path::PathBuf::from),
    };
    let options = ControlOptions::resolve(given, &names).map_err(|e| e.to_string())?;
    options.check(&flags, &names).map_err(|e| e.to_string())?;
    let Some(port) = options.port else { return Ok(None) };
    if options.token.is_none() && options.token_file.is_none() {
        return Err(format!(
            "the argument '{} <PORT>' needs '{} <TOKEN>' or '{} <FILE>' (or {} or {})",
            flags.port, flags.token, flags.token_file, names.token, names.token_file
        ));
    }
    let token = options.server_token().map_err(|e| e.to_string())?;
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("pdfcraft: {}\n", options.token_notice(&token)));
    Ok(Some((port, token)))
}

/// A bad command line: say why as clap would, and exit with the usage status.
fn usage_error(message: &str) -> ! {
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("error: {message}\n\nFor more information, try '--help'.\n"));
    std::process::exit(craft::automation::args::USAGE_EXIT_CODE)
}

/// Whether the window is drawn on the processor (src/soft) rather than through wgpu or OpenGL:
/// when `PDFCRAFT_RENDERER` asks for it, and by itself in a Remote Desktop session (`remote`) on a
/// machine without a graphics processor, which is asked only then. There wgpu draws on the
/// processor too (WARP), but the whole window every frame, and Remote Desktop encodes and sends
/// every frame whole: scrolling a page crawled on Azure Virtual Desktop hosts without a GPU. At
/// the machine's own display, and wherever there is a graphics processor, nothing changes.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn draws_in_software(choice: RendererChoice, remote: bool, has_graphics_processor: impl FnOnce() -> bool) -> bool {
    match choice {
        RendererChoice::Software => true,
        RendererChoice::Auto => remote && !has_graphics_processor(),
        RendererChoice::Wgpu | RendererChoice::Gl => false,
    }
}

/// Whether Direct3D 12 finds anything but a software adapter. Creates and drops a wgpu instance,
/// which takes a moment; asked only in a Remote Desktop session.
#[cfg(target_os = "windows")]
fn has_graphics_processor() -> bool {
    use eframe::wgpu;
    // The instance the window itself would be drawn with, but always with Direct3D 12: a
    // `WGPU_BACKEND` that leaves it out (`gl`) chooses how wgpu draws, not whether there is a GPU,
    // and an instance without the backend would find no adapter on it.
    let mut setup = native_options(false, eframe::Renderer::Wgpu).wgpu_options.wgpu_setup;
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut setup {
        create.instance_descriptor.backends = wgpu::Backends::DX12;
    }
    let instance = pollster::block_on(setup.new_instance());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12));
    let hardware = adapters.iter().map(wgpu::Adapter::get_info).find(|info| info.device_type != wgpu::DeviceType::Cpu);
    match &hardware {
        Some(info) => log::info!("Remote Desktop session with a graphics processor ({}): drawing with it", info.name),
        None => log::info!("Remote Desktop session without a graphics processor ({} software adapters)", adapters.len()),
    }
    hardware.is_some()
}

/// Whether this process draws to a Remote Desktop session rather than the machine's own display
/// (`SM_REMOTESESSION`, Azure Virtual Desktop included).
#[cfg(target_os = "windows")]
fn remote_session() -> bool {
    winsafe::GetSystemMetrics(winsafe::co::SM::REMOTESESSION) != 0
}

/// Frames a second the software renderer draws at most: nothing waits for a display there. A
/// Remote Desktop session seldom shows more than thirty, and every frame beyond what it shows is
/// drawn, encoded and queued for nothing.
#[cfg(target_os = "windows")]
fn software_frame_interval(remote: bool) -> std::time::Duration {
    std::time::Duration::from_secs_f32(1.0 / if remote { 30.0 } else { 60.0 })
}

/// Runs the app drawn on the processor (src/soft), with the window and settings it would have had.
#[cfg(target_os = "windows")]
fn run_in_software(launch: Launch, started: Rc<Cell<bool>>, instance: Option<&single_instance::Server>) -> eframe::Result {
    // Only the window and the settings file are taken; the renderer named here is never started.
    let native = native_options(launch.integrated(), eframe::Renderer::Glow);
    let remote = remote_session();
    log::info!("renderer: software{}", if remote { " (Remote Desktop session)" } else { "" });
    // The software renderer's creation context can't carry the window as eframe's does
    // (`cc.winit_window()`), so it is handed to `app_creator` beside it.
    let handed: HandedWindow = Rc::default();
    let slot = Rc::clone(&handed);
    let setup = soft::Setup {
        viewport: native.viewport,
        settings_file: native.persistence_path,
        clipboard_shortcuts: native.clipboard_shortcuts,
        frame_interval: software_frame_interval(remote),
        app_creator: app_creator(launch, started, instance, Some(handed)),
        window_created: Box::new(move |window| *slot.borrow_mut() = Some(std::sync::Arc::clone(window))),
    };
    soft::run(setup).map_err(|e| {
        log::error!("the software renderer didn't start: {e}. Set PDFCRAFT_RENDERER=wgpu to draw through Direct3D instead.");
        eframe::Error::AppCreation(e.into())
    })
}

/// The window the software renderer made, for `app_creator`.
#[cfg(target_os = "windows")]
type HandedWindow = Rc<std::cell::RefCell<Option<std::sync::Arc<winit::window::Window>>>>;

/// Whether a failed run should be retried with OpenGL: only when wgpu was tried first by choice of
/// nobody, and it failed before the app was created (so while starting the renderer, not later).
fn retry_with_gl(choice: RendererChoice, app_started: bool) -> bool {
    choice == RendererChoice::Auto && !app_started
}

/// The window and renderer settings for one run.
fn native_options(integrated: bool, renderer: eframe::Renderer) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(app_title())
        .with_inner_size([1440.0, 920.0])
        .with_min_inner_size(pdfcraft_ui_egui::MIN_WINDOW_SIZE)
        .with_drag_and_drop(true)
        // Wayland app id: matches packaging/linux/ai.storyteller.pdfcraft.desktop (or .nightly).
        .with_app_id(app_id());
    // eframe replaces ICON_BIG with a system-sized icon on its first active frame.
    // An explicitly empty icon disables that setter (None selects eframe's default).
    // Windows installs both sizes directly through winit in app_creator instead.
    #[cfg(target_os = "windows")]
    {
        viewport = viewport.with_icon(egui::IconData::default());
    }
    // Dock, taskbar, Alt-Tab and launcher icon when running unbundled.
    #[cfg(not(target_os = "windows"))]
    match eframe::icon_data::from_png_bytes(app_icon_png()) {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(e) => log::warn!("app icon: {e}"),
    }
    if integrated {
        // macOS keeps its traffic lights over the app's bar; elsewhere the app's bar is the whole
        // title bar, with its own caption buttons.
        viewport = if cfg!(target_os = "macos") {
            viewport.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false)
        } else {
            viewport.with_decorations(false)
        };
    }
    let persistence_path = settings_dir().map(|d| d.join("app.ron"));
    // Set explicitly, so the renderer never depends on which one eframe defaults to.
    let mut native = eframe::NativeOptions { viewport, persistence_path, renderer, ..Default::default() };
    // PdfCraft installs its own last-resort system face (`PDFCRAFT_SYSTEM_FONTS`); eframe's
    // provider would read every installed face, including proprietary ones, into every UI pass.
    native.system_font_fallback = false;
    if renderer == eframe::Renderer::Wgpu {
        configure_gpu(&mut native);
    }
    native
}

/// What the command line asked for, kept so a second run (with OpenGL) can start the same way.
#[derive(Clone)]
struct Launch {
    startup_time: std::time::Instant,
    files: Vec<String>,
    options: Vec<(String, String)>,
    /// The control server's port and token, when `--control` asked for one.
    control: Option<(u16, String)>,
    create_images: bool,
    /// `--combine`: the files go to the Combine files tab.
    combine: bool,
    /// Arguments that weren't UTF-8 and were left out.
    skipped: Vec<String>,
    /// Who draws the root window's frame.
    frame: craft::window::policy::Decision,
    requires_native_frame: bool,
    /// The language the interface starts in, whose fonts are installed with the runtime.
    lang: pdfcraft_ui_egui::i18n::Lang,
    two_paged: bool,
    nightly_watch: nightly_session::Shared,
    /// The window is drawn on the processor (src/soft), not through eframe's renderers.
    software: bool,
}

impl Launch {
    /// Whether the app's bar is the title bar.
    fn integrated(&self) -> bool {
        !matches!(self.frame.frame, craft::window::policy::Frame::Native)
    }
}

/// The language the interface starts in: the last valid `--language`, else the saved preference,
/// else the system's, as the app applies them once it is created.
fn startup_lang(saved: Option<&str>, options: &[(String, String)]) -> pdfcraft_ui_egui::i18n::Lang {
    use pdfcraft_ui_egui::i18n::{AUTO, Lang, normalize_pref};
    let given = options.iter().rev().filter(|(key, _)| key == "language").find_map(|(_, value)| normalize_pref(value));
    Lang::from_pref(given.or_else(|| saved.and_then(normalize_pref)).unwrap_or(AUTO))
}

/// Installs the framework runtime on eframe's context, with the root window's frame and the
/// interface fonts of `lang`. Once per context, before the app is built.
fn install_runtime(
    cc: &eframe::CreationContext<'_>,
    #[cfg(target_os = "windows")] window: Option<&std::sync::Arc<winit::window::Window>>,
    frame: craft::window::policy::Decision,
    lang: pdfcraft_ui_egui::i18n::Lang,
) -> Result<(), String> {
    use craft::host::target::{Backend, ShellInfo};
    use craft::ui::InstallSpec;
    let ctx = cc.egui_ctx.clone();
    let system = craft::ui::runtime::env::SystemReader::start(move || ctx.request_repaint());
    #[cfg(target_os = "windows")]
    let windows = std::sync::Arc::new(desktop_monitors::DesktopWindows::new(window));
    #[cfg(not(target_os = "windows"))]
    let windows = std::sync::Arc::new(craft::window::system::SystemWindows);
    let spec = InstallSpec::new(ShellInfo::default().backend(Backend::from_env()), windows).system(system).app_id(app_id()).frame(frame);
    craft::ui::shell::embed::install(&cc.egui_ctx, spec, &pdfcraft_ui_egui::fonts::ui_fonts(lang))
        .map(drop)
        .map_err(|error| format!("the runtime could not be installed: {error}"))
}

/// Decode `png` as a [`winit::window::Icon`] for the Windows taskbar and Alt+Tab (`ICON_BIG`).
#[cfg(target_os = "windows")]
fn taskbar_icon(png: &[u8]) -> Option<winit::window::Icon> {
    let icon = match eframe::icon_data::from_png_bytes(png) {
        Ok(icon) => icon,
        Err(e) => {
            log::warn!("taskbar icon: {e}");
            return None;
        }
    };
    match winit::window::Icon::from_rgba(icon.rgba, icon.width, icon.height) {
        Ok(icon) => Some(icon),
        Err(e) => {
            log::warn!("taskbar icon: {e}");
            None
        }
    }
}

/// Install the decoded [`winit::window::Icon`] from `png` via `set` when decoding succeeds.
#[cfg(target_os = "windows")]
fn install_taskbar_icon(png: &[u8], set: impl FnOnce(winit::window::Icon)) {
    if let Some(icon) = taskbar_icon(png) {
        set(icon);
    }
}

/// Install both window icons before the first frame. eframe's icon setter is disabled in
/// `native_options`, so it cannot replace the full-resolution taskbar/Alt+Tab icon (#3818).
#[cfg(target_os = "windows")]
fn set_taskbar_icon(window: &winit::window::Window) {
    use winit::platform::windows::{IconExtWindows as _, WindowExtWindows as _};
    install_taskbar_icon(app_icon_png(), |icon| window.set_taskbar_icon(Some(icon)));
    // The title bar's icon: the small image drawn for this scale in the exe's own icon (build.rs).
    let side = (16.0 * window.scale_factor()).round().clamp(16.0, 256.0) as u32;
    match winit::window::Icon::from_resource(1, Some(winit::dpi::PhysicalSize::new(side, side))) {
        Ok(icon) => window.set_window_icon(Some(icon)),
        Err(e) => log::warn!("window icon: {e}"),
    }
}

/// Build the [`eframe::AppCreator`] closure that initializes [`PdfCraftApp`] once the window and renderer are ready.
fn app_creator<'a>(
    launch: Launch,
    started: Rc<Cell<bool>>,
    instance: Option<&'a single_instance::Server>,
    #[cfg(target_os = "windows")] handed: Option<HandedWindow>,
    #[cfg(target_os = "macos")] apple_events: &'a apple_events::AppleEvents,
) -> eframe::AppCreator<'a> {
    let Launch {
        startup_time,
        files,
        options,
        control,
        create_images,
        combine,
        skipped,
        frame,
        requires_native_frame,
        lang,
        two_paged,
        nightly_watch,
        software,
    } = launch;
    // Whether the app's own bar is the title bar, so the window is undecorated.
    #[cfg(target_os = "windows")]
    let integrated = !matches!(frame.frame, craft::window::policy::Frame::Native);
    Box::new(move |cc| {
        started.set(true);
        // eframe's window, or the one the software renderer handed over: the same window for the
        // runtime's monitors, the placement, the frame guard, the icons and the file panels.
        #[cfg(target_os = "windows")]
        let handed = handed.and_then(|slot| slot.borrow_mut().take());
        #[cfg(target_os = "windows")]
        let window = cc.winit_window().cloned().or_else(|| handed.clone());
        startup_stage(startup_time, "renderer ready, installing fonts and runtime");
        install_runtime(
            cc,
            #[cfg(target_os = "windows")]
            window.as_ref(),
            frame,
            lang,
        )?;
        let ctx = cc.egui_ctx.clone();
        let wake = craft::host::Wake::new(move || ctx.request_repaint());
        // Files a second launch hands over arrive through the single-instance server.
        // PLAN: assumed single_instance::Server::connect(&self, &egui::Context) -> FileIntake and apple_events::AppleEvents::connect(&self, IntakeSender, &egui::Context) (pdf-shell-w6).
        let intake = match instance {
            Some(server) => server.connect(&cc.egui_ctx),
            None => craft::platform::open::FileIntake::new(wake).0,
        };
        // Finder, Open With and the Dock deliver files as Apple events, not arguments; each frame
        // drains them into the intake.
        #[cfg(target_os = "macos")]
        let apple_events_poll = apple_events.connect(intake.sender(), &cc.egui_ctx);
        startup_stage(startup_time, "initializing application and recovery");
        let mut app = PdfCraftApp::with_intake(&cc.egui_ctx, intake);
        app.requires_native_frame = requires_native_frame;
        #[cfg(target_os = "linux")]
        if let Some(window) = cc.winit_window() {
            use raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
            if window.display_handle().is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Wayland(_))) {
                app.use_wayland_clipboard(&cc.egui_ctx);
            }
        }
        let exit_watch = nightly_watch.clone();
        app.at_exit = Some(Box::new(move || nightly_session::finish_once(&exit_watch, true)));
        #[cfg(target_os = "macos")]
        {
            app.os_events = Some(apple_events_poll);
        }
        // First start (or settings from before Units existed): the region's unit.
        app.units = pdfcraft_ui_egui::units::Unit::system();
        // The system's reopen-windows choice (macOS) starts the preference; a saved choice replaces it.
        app.reopen_last_session = reopen::system_default();
        startup_stage(startup_time, "applying preferences");
        let settings = pdfcraft_ui_egui::settings::open();
        app.apply_settings(settings.get());
        app.attach_settings(settings);
        #[cfg(target_os = "windows")]
        if let Some(window) = &window {
            // The software renderer's frame carries no window handle; eframe's does.
            if let Some(handed) = handed {
                app.root_window = Some(pdfcraft_ui_egui::RootWindow(Box::new(handed)));
            }
            window_placement::restore(window, cc.storage, cc.egui_ctx.zoom_factor());
            let root = std::sync::Arc::downgrade(window);
            app.save_window_placement = Some(Box::new(move |storage| {
                if let Some(window) = root.upgrade() {
                    window_placement::save(&window, storage);
                }
            }));
            // The undecorated window must stay borderless, or the caption and border the toolkit gives it
            // offset the drawn content from the pointer on some systems (#8845, #8793).
            if integrated {
                app.window_frame = window_frame::guard(window);
            }
            set_taskbar_icon(window);
            // Files from another launch bring the window forward without the Left Alt press
            // winit's focus sends to the whole system (#10340).
            app.raise_window = window_raise::raiser(window);
        }
        app.set_startup_update_check(!is_nightly());
        app.printer_source = Some(pdfcraft_ui_egui::system_printers());
        app.two_sided_source = Some(pdfcraft_ui_egui::system_two_sided());
        app.os_key_store_ids = cfg!(any(target_os = "macos", target_os = "windows"));
        // The native menu bar. Its Quit (⌘Q) closes the window rather than ending the process as
        // winit's does (#1136), so the close path asks about unsaved changes, as for the close
        // button.
        #[cfg(target_os = "macos")]
        if !app.install_native_menu(&cc.egui_ctx) {
            log::warn!("couldn't install the macOS menu bar; the menus stay in the window");
        }
        // `--control` was asked for: carrying on without the server would leave a script driving
        // nothing, so a port that can't be listened on stops the launch before any document opens.
        let mut launched_control = None;
        if let Some((port, token)) = &control {
            let host = craft::ui::runtime::windows::WindowHost::of(&cc.egui_ctx);
            let (requests, listening) =
                craft::automation::server::listen(*port, token.clone(), host).map_err(|e| format!("--control {port}: {e}"))?;
            launched_control = Some(listening.addr.port());
            // The bound address, so a caller of `--control 0` learns the port the system picked (#9158).
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("pdfcraft: control server listening on {}\n", listening.addr));
            app.attach_control(craft::automation::ControlChannel::new(requests), Some(listening));
        }
        // A nightly lets no agents into the window, nor does a run without a settings folder.
        if !is_nightly()
            && let Some(dir) = settings_dir()
        {
            app.with_agents(agents_link(&cc.egui_ctx, dir, control.is_some().then_some(launched_control)));
        }
        // The OCR Verify screen stores its per-language dictionary in the data folder.
        app.ocr_verify.dictionary_dir = pdfcraft_ui_egui::settings::dictionary_dir();
        app.build_commit = option_env!("PDFCRAFT_BUILD_SHA").map(str::to_owned);
        app.build_date = option_env!("PDFCRAFT_BUILD_DATE").map(str::to_owned);
        app.build_version = Some(built_version().to_owned());
        if let Some(state) = &cc.wgpu_render_state {
            let adapter = state.adapter.get_info();
            let max_texture_dimension_2d = state.device.limits().max_texture_dimension_2d;
            log::info!(
                "renderer: wgpu; adapter: {} ({:?}, {:?}); max_texture_dimension_2d: {max_texture_dimension_2d}",
                adapter.name,
                adapter.device_type,
                adapter.backend
            );
            let software = adapter.device_type == eframe::wgpu::DeviceType::Cpu;
            app.renderer = Some(pdfcraft_engine::build_info::renderer_wgpu(
                &adapter.name,
                &format!("{:?}", adapter.backend),
                &format!("{:?}", adapter.device_type),
                software,
            ));
            notify_software_renderer(&mut app, adapter.device_type);
        } else if software {
            // The software renderer has logged itself already (`run_in_software`).
            app.renderer = Some("Software, processor (softbuffer)".to_owned());
        } else {
            app.renderer = Some("OpenGL (glow)".to_owned());
            log::info!("renderer: OpenGL (glow)");
        }
        // A portable marker whose data folder can't be written (#157): say where settings went.
        if let Some(warning) = &pdfcraft_ui_egui::settings::resolution().warning {
            app.notify(warning.clone());
        }
        startup_stage(startup_time, "restoring session and opening requested documents");
        let defer_layout = two_paged && !files.is_empty() && !create_images;
        if create_images {
            // As for an image that can't be read: the import stops, rather than making a PDF
            // without the image.
            if !skipped.is_empty() {
                app.notify_fmt("Couldn't read {name}: {e}", &[("name", &skipped.join(", ")), ("e", "the name is not UTF-8")]);
            } else if let Err(e) = app.begin_image_import_paths(&cc.egui_ctx, &files) {
                app.notify(e);
            }
        } else if combine {
            app.reopen_last_files(&[]);
            app.combine_paths(&cc.egui_ctx, &files);
        } else {
            // With the preference on, last session's files come back first; files named on
            // the command line open after them, in front (#442).
            app.reopen_last_files(&files);
            startup::open_files(&mut app, &files, two_paged);
        }
        // An update that failed after the last session closed (#5546). Only the Windows update
        // helper records one, and only Windows builds take craft-update. After the files open, so
        // a file error shows with it instead of replacing it.
        #[cfg(windows)]
        if let Ok(paths) = craft_update::Paths::for_app(&pdfcraft_ui_egui::UPDATE_APP) {
            notify_failed_update(&mut app, &paths);
        }
        for (k, v) in options {
            let result = if defer_layout && k == "layout" { app.set_launch_layout(&v) } else { app.set_option(&cc.egui_ctx, &k, &v) };
            if let Err(e) = result {
                log::warn!("--{k} {v}: {e}");
            }
        }
        if !create_images && !skipped.is_empty() {
            app.notify_fmt("Left out because the name is not UTF-8, so PdfCraft can't use it: {names}", &[("names", &skipped.join(", "))]);
        }
        startup_stage(startup_time, "entering UI event loop");
        app.startup_time = Some(startup_time);
        Ok(Box::new(app))
    })
}

/// Tell the user when wgpu draws on the processor (WARP on Windows, llvmpipe on Linux) rather than
/// a GPU, which makes everything slower. egui-wgpu only logs it, so the reporter of #519 had to find
/// it in pdfcraft.log. The OpenGL fallback isn't covered: glow only reports its renderer through
/// `unsafe` calls.
fn notify_software_renderer(app: &mut PdfCraftApp, device_type: eframe::wgpu::DeviceType) {
    if device_type == eframe::wgpu::DeviceType::Cpu {
        app.notify_tr("PdfCraft is drawing without a graphics processor, so it may be slow. Updating the graphics driver may help.");
    }
}

/// Tell the user why the last update didn't install. On Windows a helper installs it once the app
/// has closed; when that fails, the helper starts the old copy again and leaves the reason for its
/// next start. Read by nothing, it left the reporter of #5546 with the same update offered again
/// and no reason.
#[cfg(windows)]
fn notify_failed_update(app: &mut PdfCraftApp, paths: &craft_update::Paths) {
    // The helper writes one line, but the file sits in the user's folder: a longer one is cut,
    // so a notice can't fill the window and the log line stays a line. Both ends are kept, since
    // an update that couldn't put the previous files back ends by saying where they are.
    const KEEP: usize = 300;
    if let Some(error) = craft_update::self_update::take_failure(paths) {
        let error = error.trim();
        let count = error.chars().count();
        let shown = if count > KEEP.saturating_mul(2) {
            let head: String = error.chars().take(KEEP).collect();
            let tail: String = error.chars().skip(count.saturating_sub(KEEP)).collect();
            format!("{head} … {tail}")
        } else {
            error.to_owned()
        };
        log::warn!("the last update didn't install: {shown}");
        // Queue the update failure without replacing any earlier startup notices.
        app.notify_fmt("The last update didn't install: {error}", &[("error", &shown)]);
    }
}

/// How wgpu finds a GPU. Each choice yields to its wgpu environment variable.
///
/// - Draw on the integrated GPU unless `WGPU_POWER_PREF` says otherwise. A PDF viewer has no use
///   for a discrete GPU, and on hybrid-graphics laptops (NVIDIA Optimus) the discrete one can lose
///   or corrupt its memory across suspend and screen lock, leaving the window illegible (issue #8).
///   It also saves battery. Machines with one GPU are unaffected.
/// - Draw on a GPU that a monitor is plugged into. Drawing on another one means every frame is
///   handed to the GPU that drives the display, and that path fails: on a desktop whose monitors
///   all hang off the discrete GPU, the integrated one leaves the window black under Wayland
///   compositors on NVIDIA, and on Windows an AMD Ryzen integrated GPU takes the display driver
///   down with it, blacking out every monitor for minutes (issue #378). When several GPUs drive a
///   display, the one driving the display the user most likely looks at wins: a built-in panel on
///   Linux (a hybrid laptop, issue #8), the primary display on Windows. Without either (a Linux
///   desktop with a monitor on each GPU, issue #445) the discrete one wins, as the integrated one
///   may fail to present there. Where the system doesn't say which GPU drives a display (macOS,
///   containers, remote sessions) the power preference alone decides.
/// - Under Wayland, the GPU the compositor draws with comes before all of that: the compositor
///   says which one it is ([`compositor_gpu::compositor_gpu`]), and frames from another GPU may
///   never reach the screen, even from the GPU behind the built-in panel when the compositor runs
///   on the discrete one.
/// - On Windows, use Direct3D 12, falling back to OpenGL, and never load Vulkan drivers unless
///   `WGPU_BACKEND` asks for them. Creating a Vulkan instance loads every installed Vulkan driver
///   into the process, and a faulty one (an Intel driver in issue #37) crashed PdfCraft before
///   its window appeared. D3D12 is the native, best-supported backend there.
/// - On Windows, Direct3D 12 presents through a DirectComposition visual rather than a swap chain
///   on the window itself, unless `WGPU_DX12_PRESENTATION_SYSTEM` says otherwise. While the window
///   is being resized, Windows stretched the window's swap chain, still at the old size, to the
///   new one, so the text shimmered and the left panel's width bounced for as long as the drag
///   lasted (issue #2738). A visual's last frame is shown at its own size instead.
fn configure_gpu(native: &mut eframe::NativeOptions) {
    let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut native.wgpu_options.wgpu_setup else { return };
    // Nothing draws or dispatches indirectly, so wgpu's check of indirect arguments only costs a
    // compute shader when the device is created, one that Metal can't compile on an Intel Iris
    // Pro: the device is lost and the window falls back to OpenGL. `WGPU_VALIDATION_INDIRECT_CALL=1`
    // turns the check back on.
    setup.instance_descriptor.flags = setup.instance_descriptor.flags.difference(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL).with_env();
    // egui-wgpu requests only 8192 pixels even when the adapter can render larger surfaces.
    // A restored 3440-point window at 250% DPI requests 8600 pixels and otherwise panics in
    // Surface::configure before the app starts. Keep the renderer's other compatible requirements,
    // but enable the adapter's actual 2D texture extent (also for smaller/downlevel adapters).
    let device_descriptor = std::sync::Arc::clone(&setup.device_descriptor);
    setup.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut descriptor = device_descriptor(adapter);
        descriptor.required_limits = surface_texture_limits(descriptor.required_limits, &adapter.limits());
        descriptor
    });
    let power_chosen = std::env::var_os("WGPU_POWER_PREF").is_some();
    let explicit_renderer = renderer_choice(std::env::var("PDFCRAFT_RENDERER").ok().as_deref()) == RendererChoice::Wgpu;
    if !power_chosen {
        setup.power_preference = eframe::wgpu::PowerPreference::LowPower;
        let displays = display_gpus();
        let compositor = compositor_gpu::compositor_gpu();
        // Always on Windows, so that an OpenGL-only GPU is declined (`wgpu_draws_with`) even when
        // no display names its GPU, as over Remote Desktop; `pick_adapter` then ranks by kind,
        // most frugal first, as wgpu's own low-power choice does.
        if !displays.is_empty() || compositor.is_some() || cfg!(target_os = "windows") {
            let backend_chosen = explicit_renderer || std::env::var_os("WGPU_BACKEND").is_some();
            setup.native_adapter_selector = Some(std::sync::Arc::new(move |adapters, surface| {
                let usable: Vec<&eframe::wgpu::Adapter> = adapters.iter().filter(|a| surface.is_none_or(|s| a.is_surface_supported(s))).collect();
                let infos: Vec<(u32, u32, eframe::wgpu::DeviceType, eframe::wgpu::Backend)> = usable
                    .iter()
                    .map(|a| {
                        let info = a.get_info();
                        (info.vendor, info.device, info.device_type, info.backend)
                    })
                    .collect();
                let picked = pick_adapter(&infos, &displays, compositor).and_then(|i| usable.get(i)).map(|a| (*a).clone());
                if let Some(a) = &picked
                    && !wgpu_draws_with(a.get_info().backend, cfg!(target_os = "windows"), backend_chosen)
                {
                    log::warn!(
                        "wgpu found no Direct3D 12 adapter for {}, only its OpenGL backend: drawing with eframe's OpenGL renderer instead",
                        a.get_info().name
                    );
                    return Err("wgpu would draw through its OpenGL backend".to_string());
                }
                match &picked {
                    // Which GPU draws is the first question when a window stays black (#8, #378, #445).
                    Some(a) => {
                        let info = a.get_info();
                        log::info!("drawing on {} ({:?}, {:?})", info.name, info.device_type, info.backend);
                    }
                    None => log::warn!("no GPU can draw to this window; {} were considered", usable.len()),
                }
                picked.ok_or_else(|| "no GPU can draw to this window".to_string())
            }));
        }
    }
    if let Some(backends) =
        automatic_windows_backends(cfg!(target_os = "windows"), std::env::var_os("WGPU_BACKEND").is_some(), power_chosen, explicit_renderer)
    {
        setup.instance_descriptor.backends = backends;
    }
    if cfg!(target_os = "windows") {
        setup.instance_descriptor.backend_options.dx12.presentation_system = dx12_presentation(eframe::wgpu::Dx12SwapchainKind::from_env());
    }
}

/// A power preference delegates adapter ranking to wgpu, bypassing the selector that declines
/// its OpenGL surface on Windows. Auto mode must then try DX12 alone before native OpenGL.
fn automatic_windows_backends(windows: bool, explicit_backend: bool, power_chosen: bool, explicit_renderer: bool) -> Option<eframe::wgpu::Backends> {
    use eframe::wgpu::Backends;
    if !windows || explicit_backend {
        return None;
    }
    Some(if power_chosen && !explicit_renderer { Backends::DX12 } else { Backends::DX12 | Backends::GL })
}

/// Whether wgpu should draw with the adapter it picked on `backend`. On Windows (`windows`) wgpu
/// reaches its OpenGL backend only for a GPU with no Direct3D 12 driver, such as Intel's Ivy
/// Bridge, and there that backend fails in `Surface::configure` a few seconds after the window
/// opens: too late for the start-up retry with OpenGL, so the app closed (#519, #4134, #5553).
/// eframe's own OpenGL renderer works on the same GPUs, so wgpu declines and that retry takes over.
/// An explicit `PDFCRAFT_RENDERER=wgpu` or `WGPU_BACKEND` selection (`backend_chosen`) is kept.
fn wgpu_draws_with(backend: eframe::wgpu::Backend, windows: bool, backend_chosen: bool) -> bool {
    !(windows && backend == eframe::wgpu::Backend::Gl && !backend_chosen)
}

/// How Direct3D 12 presents on Windows: through a DirectComposition visual (issue #2738), unless
/// `WGPU_DX12_PRESENTATION_SYSTEM` asked for something else (`asked`).
fn dx12_presentation(asked: Option<eframe::wgpu::Dx12SwapchainKind>) -> eframe::wgpu::Dx12SwapchainKind {
    asked.unwrap_or(eframe::wgpu::Dx12SwapchainKind::DxgiFromVisual)
}

/// Surface textures must fit the device's enabled limits, not just the physical GPU's limits.
/// Clamp egui-wgpu's backend-specific requirements before enabling the adapter's full 2D extent.
fn surface_texture_limits(mut required: eframe::wgpu::Limits, supported: &eframe::wgpu::Limits) -> eframe::wgpu::Limits {
    required = required.or_worse_values_from(supported);
    required.max_texture_dimension_2d = supported.max_texture_dimension_2d;
    required
}

/// A GPU with a connected monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayGpu {
    /// PCI `(vendor, device)` ids.
    pci: (u32, u32),
    /// Whether it drives the display the user most likely looks at: on Linux a built-in panel
    /// (`eDP`, `LVDS` or `DSI`), on Windows the primary display.
    primary: bool,
}

/// The GPUs with a connected monitor, as far as the system says: Linux reads the DRM connectors
/// in sysfs, Windows asks for the display devices attached to the desktop. Empty elsewhere.
fn display_gpus() -> Vec<DisplayGpu> {
    #[cfg(target_os = "linux")]
    {
        linux_display_gpus(std::path::Path::new("/sys/class/drm"))
    }
    #[cfg(target_os = "windows")]
    {
        windows_display_gpus()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Vec::new()
    }
}

/// Records one display of GPU `pci`; a GPU driving several displays is one entry.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
fn add_display_gpu(gpus: &mut Vec<DisplayGpu>, pci: (u32, u32), primary: bool) {
    match gpus.iter_mut().find(|g| g.pci == pci) {
        Some(gpu) => gpu.primary |= primary,
        None => gpus.push(DisplayGpu { pci, primary }),
    }
}

/// The GPUs driving a display attached to the desktop, from `EnumDisplayDevices`. Each entry it
/// lists is one display device of an adapter (`\\.\DISPLAY1`, "NVIDIA GeForce RTX 3090"), with the
/// adapter's PCI ids in its device id (`PCI\VEN_10DE&DEV_2204&SUBSYS_40421458&REV_A1`); a GPU with
/// no monitor lists its devices as not attached. Issue #378: a Ryzen desktop with the monitors on
/// an NVIDIA card, where the integrated GPU would otherwise be chosen.
#[cfg(target_os = "windows")]
fn windows_display_gpus() -> Vec<DisplayGpu> {
    use winsafe::co::DISPLAY_DEVICE as Flags;
    let mut gpus: Vec<DisplayGpu> = Vec::new();
    // A machine has a handful of display devices; the cap only bounds a runaway enumeration.
    for device in winsafe::EnumDisplayDevices(None, None).take(256) {
        let device = match device {
            Ok(d) => d,
            // The enumeration ends with "no more items" or, from a driver, with any error.
            Err(e) => {
                log::debug!("display devices: {e}");
                break;
            }
        };
        if !device.StateFlags.has(Flags::ATTACHED_TO_DESKTOP) {
            continue;
        }
        let Some(pci) = pci_ids(&device.DeviceID()) else { continue };
        add_display_gpu(&mut gpus, pci, device.StateFlags.has(Flags::PRIMARY_DEVICE));
    }
    gpus
}

/// The PCI `(vendor, device)` ids in a Windows device id such as
/// `PCI\VEN_10DE&DEV_2204&SUBSYS_40421458&REV_A1`; `None` for any other kind of device.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn pci_ids(device_id: &str) -> Option<(u32, u32)> {
    let field = |key: &str| {
        device_id.split(['\\', '&']).find_map(|part| {
            let (name, hex) = part.split_at_checked(key.len())?;
            if name.eq_ignore_ascii_case(key) { u32::from_str_radix(hex, 16).ok() } else { None }
        })
    };
    Some((field("VEN_")?, field("DEV_")?))
}

/// Whether a DRM connector name (`eDP-1`, `LVDS-1`, `DSI-1`) is a laptop's built-in panel.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_internal_panel(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|kind| connector.starts_with(kind))
}

/// The GPUs with a connected monitor, read from the DRM connectors under `drm` (`card1-DP-3/status`
/// is `connected`, `card1/device/{vendor,device}` hold `0x10de`).
#[cfg(target_os = "linux")]
fn linux_display_gpus(drm: &std::path::Path) -> Vec<DisplayGpu> {
    let read_hex = |p: std::path::PathBuf| -> Option<u32> {
        let s = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("could not read {}: {error}", p.display());
                }
                return None;
            }
        };
        u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()
    };
    let mut gpus: Vec<DisplayGpu> = Vec::new();
    let Ok(entries) = std::fs::read_dir(drm) else { return gpus };
    // A machine has a handful of connectors; the cap only bounds a pathological sysfs.
    for entry in entries.flatten().take(256) {
        let name = entry.file_name();
        let Some((card, connector)) = name.to_str().and_then(|n| n.split_once('-')) else { continue };
        let connected = std::fs::read_to_string(entry.path().join("status")).is_ok_and(|s| s.trim() == "connected");
        if !connected {
            continue;
        }
        let device = drm.join(card).join("device");
        let (Some(v), Some(d)) = (read_hex(device.join("vendor")), read_hex(device.join("device"))) else { continue };
        add_display_gpu(&mut gpus, (v, d), is_internal_panel(connector));
    }
    gpus
}

/// Index of the adapter to draw with: the GPU the Wayland compositor draws with (`compositor`, by
/// PCI ids) first, then one that drives a display. Among several of those, the one driving the
/// primary display (a hybrid laptop's panel, #8; the primary display on Windows, #378), or else,
/// with no primary display known (a Linux desktop with a monitor on each GPU, #445), the discrete
/// one. Otherwise the most frugal kind: integrated, discrete, other, virtual, software.
///
/// On Windows wgpu offers a Direct3D 12 GPU through OpenGL too, and declines OpenGL there
/// (`wgpu_draws_with`), so an OpenGL adapter comes after another adapter of its vendor. wgpu's
/// OpenGL adapter has no device id and guesses its kind (every Intel GPU is integrated), so it is
/// matched by vendor alone, before its kind is compared: an Intel discrete GPU's Direct3D 12
/// adapter beats its own OpenGL one. A GPU with only OpenGL (Intel's Ivy Bridge) still beats the
/// software adapter, Microsoft's.
fn pick_adapter(
    adapters: &[(u32, u32, eframe::wgpu::DeviceType, eframe::wgpu::Backend)],
    displays: &[DisplayGpu],
    compositor: Option<(u32, u32)>,
) -> Option<usize> {
    use eframe::wgpu::{Backend, DeviceType};
    let display = |pci: (u32, u32)| displays.iter().find(|g| g.pci == pci);
    let multi_gpu_desktop = displays.len() > 1 && !displays.iter().any(|g| g.primary);
    adapters
        .iter()
        .enumerate()
        .min_by_key(|(_, (vendor, device, kind, backend))| {
            let shown = display((*vendor, *device));
            let drives_display = shown.is_some();
            let drives_primary = shown.is_some_and(|g| g.primary);
            let rank = match kind {
                // On a desktop with monitors on both, the integrated GPU can accept the window and
                // still fail to present to it (#445).
                DeviceType::DiscreteGpu if drives_display && multi_gpu_desktop => 0,
                DeviceType::IntegratedGpu => 1,
                DeviceType::DiscreteGpu => 2,
                DeviceType::Other => 3,
                DeviceType::VirtualGpu => 4,
                DeviceType::Cpu => 5,
            };
            let gl = *backend == Backend::Gl;
            let vendor_has_more = gl && adapters.iter().any(|(v, _, _, b)| v == vendor && *b != Backend::Gl);
            (compositor != Some((*vendor, *device)), !drives_display, !drives_primary, vendor_has_more, rank, gl)
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod nightly_bootstrap_tests {
    use super::{
        APP_ICON_PNG, APP_ID, app_icon_png, app_id, app_title, built_version, initialize_nightly_process_identity, is_nightly, nightly_version_line,
        refusal_dialog,
    };
    use crate::build_flavor::BuildFlavor;

    #[test]
    fn stable_defaults_and_nightly_version_line() {
        assert!(!is_nightly());
        assert_eq!(app_id(), APP_ID);
        assert_eq!(app_title(), "PdfCraft");
        assert_eq!(app_icon_png(), APP_ICON_PNG);
        assert!(!built_version().is_empty());
        assert_eq!(nightly_version_line(), format!("PdfCraft {} (nightly-v1)", built_version()));
        assert!(initialize_nightly_process_identity().is_ok());
    }

    #[test]
    fn refusal_dialog_never_blocks_macos_or_headless_or_stable() {
        assert!(refusal_dialog(BuildFlavor::NightlyV1, true, false));
        assert!(!refusal_dialog(BuildFlavor::NightlyV1, true, true));
        assert!(!refusal_dialog(BuildFlavor::NightlyV1, false, false));
        assert!(!refusal_dialog(BuildFlavor::Stable, true, false));
    }
}
