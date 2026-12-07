//! `cargo xtask ui-check [scenario…]`: drive the built desktop app through its control channel,
//! take screenshots and check the interface, so a change to UI code can be shown to work.
//!
//! - Builds `pdfcraft` and `pdfcraft-cli` (`cargo build -j 2`) first, then runs one app at a
//!   time: a build and the app never run together.
//! - Each scenario gets a scratch folder under `target/ui-check/<run>/<scenario>/`: its own XDG
//!   settings folders with a seeded `app.ron` ([`isolate`]), a generated fixture PDF, the app's
//!   log, the screenshots, every `ui.inspect` tree and `report.json`. The user's own
//!   `~/.config/pdfcraft/app.ron` is checked to be unchanged afterwards.
//! - Steps go through `pdfcraft-cli ui --control <file> …`, which already authenticates, checks
//!   the control file's owner and permissions, and decodes screenshots.
//! - Screenshots are compared with baselines in `target/ui-check/baselines/` (or `--baselines
//!   DIR`): same size and at most 0.2 % of pixels differing by more than 8 in a channel
//!   ([`image`]). A baseline recorded on another setup (system, scale) is skipped, not passed.
//!   `--update-baselines` records them; it refuses to run under CI (`CI` set).
//! - The control channel stays opt-in: the runner passes `--control` to the app it starts, which
//!   listens on loopback with a fresh token in an owner-only file inside the scratch folder.
//!
//! The app needs a display (Wayland or X11); in a sandbox without one it can't start.

mod image;
mod isolate;
mod scenario;
mod tree;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use scenario::{Scenario, Step};

const USAGE: &str =
    "usage: cargo xtask ui-check [scenario.toml|json …] [--update-baselines] [--baselines DIR] [--out DIR] [--no-build] [--app PATH] [--cli PATH]
With no scenario, runs every one in xtask/ui-check/scenarios/.";

struct Options {
    scenarios: Vec<PathBuf>,
    update_baselines: bool,
    baselines: PathBuf,
    out: PathBuf,
    build: bool,
    app: PathBuf,
    cli: PathBuf,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn parse(args: &[String]) -> Result<Options> {
    let root = repo_root();
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| root.join("target"));
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
    let mut o = Options {
        scenarios: Vec::new(),
        update_baselines: false,
        baselines: target.join("ui-check").join("baselines"),
        out: target.join("ui-check").join(stamp),
        build: true,
        app: target.join("debug").join("pdfcraft"),
        cli: target.join("debug").join("pdfcraft-cli"),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().map(PathBuf::from).ok_or_else(|| anyhow!("{name} needs a value\n{USAGE}"));
        match a.as_str() {
            "--update-baselines" => o.update_baselines = true,
            "--baselines" => o.baselines = value("--baselines")?,
            "--out" => o.out = value("--out")?,
            "--no-build" => o.build = false,
            "--app" => o.app = value("--app")?,
            "--cli" => o.cli = value("--cli")?,
            "-h" | "--help" => bail!("{USAGE}"),
            flag if flag.starts_with('-') => bail!("unknown option {flag}\n{USAGE}"),
            path => o.scenarios.push(PathBuf::from(path)),
        }
    }
    // Absolute, always: the app ignores a relative XDG_CONFIG_HOME (as the XDG rules say) and
    // would use the user's own settings folder instead of the scratch one.
    o.out = std::path::absolute(&o.out).with_context(|| format!("making {} absolute", o.out.display()))?;
    o.baselines = std::path::absolute(&o.baselines).with_context(|| format!("making {} absolute", o.baselines.display()))?;
    if o.update_baselines && under_ci() {
        bail!("--update-baselines never runs under CI (CI is set): record baselines on a workstation and review them");
    }
    if o.scenarios.is_empty() {
        let dir = root.join("xtask/ui-check/scenarios");
        let mut all: Vec<PathBuf> = std::fs::read_dir(&dir)
            .with_context(|| format!("reading {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml" || x == "json"))
            .collect();
        all.sort();
        o.scenarios = all;
    }
    Ok(o)
}

/// Whether a `ui.set` error is the app refusing a value it doesn't offer (`… must be one of …`,
/// as a build without translations answers `language`), the one error `or_skip` skips. Any
/// other error, a crash or a timeout included, fails the step.
fn is_refused_value(error: &str) -> bool {
    error.contains(" must be one of ")
}

/// Whether this runs under CI: `CI` set to anything but empty, `false` or `0`.
fn under_ci() -> bool {
    std::env::var("CI").is_ok_and(|v| !v.is_empty() && v != "false" && v != "0")
}

pub fn run(args: &[String]) -> Result<()> {
    let o = parse(args)?;
    if !isolate::XDG_PLATFORM {
        isolate::prepare(&o.out)?; // says why it refuses
    }
    // Every scenario is read before anything runs, so a typo fails at once.
    let scenarios: Vec<(PathBuf, Scenario)> = o.scenarios.iter().map(|p| Scenario::load(p).map(|s| (p.clone(), s))).collect::<Result<_>>()?;
    // A name is a folder for the run's files and the baselines: two would overwrite each other.
    for (i, (path, s)) in scenarios.iter().enumerate() {
        if let Some((other, _)) = scenarios[..i].iter().find(|(_, t)| t.name == s.name) {
            bail!("{} and {} are both named {:?}; scenario names must differ", other.display(), path.display(), s.name);
        }
    }
    if o.build {
        let jobs = std::env::var("CARGO_BUILD_JOBS").unwrap_or_else(|_| "2".into());
        let status = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args(["build", "-j", &jobs, "-p", "pdfcraft", "-p", "pdfcraft-cli"])
            .current_dir(repo_root())
            .status()
            .context("running cargo build")?;
        if !status.success() {
            bail!("cargo build failed");
        }
    }
    for exe in [&o.app, &o.cli] {
        if !exe.is_file() {
            bail!("{} is missing: build it (cargo build -p pdfcraft -p pdfcraft-cli) or pass --app / --cli", exe.display());
        }
    }
    std::fs::create_dir_all(&o.out)?;
    let real = isolate::real_settings();
    let before = real.as_deref().and_then(isolate::stamp);
    let mut reports = Vec::new();
    let mut failed = 0;
    for (path, s) in &scenarios {
        println!("ui-check: {} ({})", s.name, path.display());
        let report = run_scenario(&o, path, s);
        let report = report.unwrap_or_else(|e| json!({ "scenario": s.name, "status": "error", "error": format!("{e:#}") }));
        let status = report["status"].as_str().unwrap_or("error").to_owned();
        println!("  {status}{}", report["error"].as_str().map(|e| format!(": {e}")).unwrap_or_default());
        if !["passed", "unverified", "skipped"].contains(&status.as_str()) {
            failed += 1;
        }
        reports.push(report);
    }
    let after = real.as_deref().and_then(isolate::stamp);
    let untouched = before == after;
    let summary = json!({
        "out": o.out.display().to_string(),
        "scenarios": reports,
        "failed": failed,
        "real_settings": real.map(|p| p.display().to_string()),
        "real_settings_unchanged": untouched,
        "tolerance": { "channel": image::CHANNEL_TOLERANCE, "max_different": image::MAX_DIFFERENT },
    });
    let report_path = o.out.join("report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&summary)?)?;
    println!("ui-check: report {}", report_path.display());
    if !untouched {
        bail!("your own settings file changed during the run; the runner must not touch it (report: {})", report_path.display());
    }
    if failed > 0 {
        bail!("{failed} scenario(s) failed; see {}", report_path.display());
    }
    Ok(())
}

/// A running app and the way to reach it.
struct App {
    child: Child,
    cli: PathBuf,
    control: PathBuf,
}

impl App {
    fn start(o: &Options, dir: &Path, fixture: Option<&Path>) -> Result<Self> {
        isolate::prepare(dir)?;
        let control = dir.join("control.json");
        let log = std::fs::File::create(dir.join("app.log"))?;
        let mut cmd = Command::new(&o.app);
        cmd.arg("--new-window").arg("--control").arg(&control);
        if let Some(f) = fixture {
            cmd.arg(f);
        }
        for (k, v) in isolate::env(dir) {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        let child = cmd.spawn().with_context(|| format!("starting {}", o.app.display()))?;
        let mut app = Self { child, cli: o.cli.clone(), control };
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if app.control.is_file() && app.call("state", &[]).is_ok() {
                return Ok(app);
            }
            if let Some(status) = app.child.try_wait()? {
                bail!("the app exited before its control channel was up ({status}); see {}", dir.join("app.log").display());
            }
            if Instant::now() > deadline {
                bail!("the app's control channel didn't come up within 60 s; see {}", dir.join("app.log").display());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Whether the app is still running.
    fn alive(&self) -> bool {
        // `try_wait` needs `&mut`; a quick state call answers the same question without it.
        self.call("state", &[]).is_ok()
    }

    /// One `pdfcraft-cli ui` call; its JSON reply.
    fn call(&self, method: &str, args: &[String]) -> Result<Value> {
        self.call_out(method, args, None)
    }

    fn call_out(&self, method: &str, args: &[String], out: Option<&Path>) -> Result<Value> {
        let mut cmd = Command::new(&self.cli);
        cmd.arg("ui").arg("--control").arg(&self.control).arg(method).args(args);
        if let Some(out) = out {
            cmd.arg("--out").arg(out);
        }
        let output = cmd.output().with_context(|| format!("running {}", self.cli.display()))?;
        if !output.status.success() {
            bail!("ui.{method} {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
        }
        serde_json::from_slice(&output.stdout).with_context(|| format!("ui.{method}: the reply isn't JSON"))
    }

    fn quit(mut self) {
        let _ = self.call("quit", &[]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn kv(key: &str, value: impl std::fmt::Display) -> String {
    format!("{key}={value}")
}

/// A value for `pdfcraft-cli ui`'s `k=v`, which parses JSON first: text that would read as JSON
/// (a number, `true`) is quoted so that it arrives as text.
fn text_arg(key: &str, value: &str) -> String {
    if serde_json::from_str::<Value>(value).is_ok() { kv(key, Value::String(value.to_owned())) } else { kv(key, value) }
}

fn window(app: &App) -> Result<[f32; 2]> {
    let state = app.call("state", &[])?;
    let (w, h, ppp) =
        (state["window"]["width"].as_f64(), state["window"]["height"].as_f64(), state["window"]["pixels_per_point"].as_f64().unwrap_or(1.0));
    match (w, h) {
        (Some(w), Some(h)) => Ok([(w * ppp) as f32, (h * ppp) as f32]),
        _ => bail!("ui.state has no window size"),
    }
}

/// Resize and give the window manager and two frames time to settle.
fn resize(app: &App, size: [u32; 2]) -> Result<()> {
    app.call("resize", &[kv("width", size[0]), kv("height", size[1])])?;
    std::thread::sleep(Duration::from_millis(500));
    app.call("state", &[])?;
    Ok(())
}

fn run_scenario(o: &Options, path: &Path, s: &Scenario) -> Result<Value> {
    let dir = o.out.join(&s.name);
    std::fs::create_dir_all(&dir)?;
    let fixture = (s.fixture == "text").then(|| dir.join("fixture.pdf"));
    if let Some(f) = &fixture {
        std::fs::write(f, isolate::fixture_pdf())?;
    }
    let app = App::start(o, &dir, fixture.as_deref())?;
    let result = run_steps(o, path, s, &dir, &app);
    app.quit();
    let (mut report, error) = match result {
        Ok(r) => (r, None),
        Err((r, e)) => (r, Some(format!("{e:#}"))),
    };
    report["scenario"] = json!(s.name);
    report["description"] = json!(s.description);
    report["dir"] = json!(dir.display().to_string());
    if let Some(e) = error {
        report["status"] = json!("failed");
        report["error"] = json!(e);
    }
    std::fs::write(dir.join("report.json"), serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

type StepsResult = std::result::Result<Value, (Value, anyhow::Error)>;

fn run_steps(o: &Options, path: &Path, s: &Scenario, dir: &Path, app: &App) -> StepsResult {
    let mut steps: Vec<Value> = Vec::new();
    let mut shots: Vec<Value> = Vec::new();
    let mut layouts: Vec<Value> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut skipped: Option<String> = None;
    let wrap = |steps: &Vec<Value>, shots: &Vec<Value>, layouts: &Vec<Value>| json!({ "steps": steps, "screenshots": shots, "layout": layouts });
    let setup = (|| -> Result<()> {
        resize(app, s.window)?;
        if let Some(theme) = &s.theme_file {
            let src = path.parent().unwrap_or(Path::new(".")).join(theme);
            let copy = dir.join("theme.toml");
            std::fs::copy(&src, &copy).with_context(|| format!("copying {}", src.display()))?;
            app.call("set", &[kv("key", "theme-file"), text_arg("value", &copy.display().to_string())])?;
        }
        Ok(())
    })();
    if let Err(e) = setup {
        return Err((wrap(&steps, &shots, &layouts), e));
    }
    for (n, step) in s.steps.iter().enumerate() {
        let started = Instant::now();
        let outcome = run_step(o, s, dir, app, n, step, &mut shots, &mut layouts);
        let mut entry = json!({ "step": n + 1, "action": step.action(), "ms": started.elapsed().as_millis() as u64 });
        match outcome {
            Ok(StepOutcome::Done) => entry["ok"] = json!(true),
            Ok(StepOutcome::Failed(why)) => {
                entry["ok"] = json!(false);
                entry["error"] = json!(why);
                failures.push(format!("step {}: {why}", n + 1));
            }
            Ok(StepOutcome::Skip(why)) => {
                entry["ok"] = json!(true);
                entry["skipped_rest"] = json!(why);
                steps.push(entry);
                skipped = Some(why);
                break;
            }
            Err(e) => {
                entry["ok"] = json!(false);
                entry["error"] = json!(format!("{e:#}"));
                steps.push(entry);
                return Err((wrap(&steps, &shots, &layouts), e.context(format!("step {} ({})", n + 1, step.action()))));
            }
        }
        steps.push(entry);
    }
    // Screenshots with no baseline to compare (none recorded, or recorded on another setup):
    // the scenario's other checks passed, but these weren't verified.
    let unverified = shots.iter().filter(|s| s["baseline"].as_str().is_some_and(|b| b.starts_with("missing") || b.starts_with("skipped"))).count();
    let mut report = wrap(&steps, &shots, &layouts);
    report["status"] = json!(if !failures.is_empty() {
        "failed"
    } else if skipped.is_some() {
        "skipped"
    } else if unverified > 0 {
        "unverified"
    } else {
        "passed"
    });
    if unverified > 0 && failures.is_empty() {
        report["error"] = json!(format!("{unverified} screenshot(s) not compared: no baseline for this setup (record with --update-baselines)"));
    }
    if let Some(why) = skipped {
        report["skipped"] = json!(why);
    }
    if !failures.is_empty() {
        report["error"] = json!(failures.join("; "));
    }
    Ok(report)
}

enum StepOutcome {
    Done,
    /// An assertion that didn't hold: the run goes on and the scenario fails.
    Failed(String),
    /// Stop here and report the scenario as skipped.
    Skip(String),
}

#[allow(clippy::too_many_arguments)]
fn run_step(
    o: &Options,
    s: &Scenario,
    dir: &Path,
    app: &App,
    n: usize,
    step: &Step,
    shots: &mut Vec<Value>,
    layouts: &mut Vec<Value>,
) -> Result<StepOutcome> {
    if let Some(set) = &step.set {
        let done = app.call("set", &[kv("key", &set.key), text_arg("value", &set.value)]);
        match (done, &set.or_skip) {
            (Ok(_), _) => {}
            // Only the app refusing the value is a reason to skip; an app that died or stopped
            // answering is a failure, whatever the step says.
            (Err(e), Some(reason)) if app.alive() && is_refused_value(&format!("{e:#}")) => {
                return Ok(StepOutcome::Skip(format!("{reason} ({e:#})")));
            }
            (Err(e), _) => return Err(e),
        }
        // A language, theme or size change lays out on the next frames.
        std::thread::sleep(Duration::from_millis(300));
    } else if let Some(id) = &step.command {
        app.call("command", &[text_arg("id", id)])?;
        std::thread::sleep(Duration::from_millis(300));
    } else if let Some(c) = &step.click {
        let args = match (&c.label, &c.id, c.at) {
            (Some(l), _, _) => vec![text_arg("label", l)],
            (_, Some(id), _) => vec![text_arg("id", id)],
            (_, _, Some([x, y])) => vec![kv("x", x), kv("y", y)],
            _ => bail!("click needs label, id or at"),
        };
        app.call("click", &args)?;
        std::thread::sleep(Duration::from_millis(300));
    } else if let Some(k) = &step.key {
        let mut args = vec![text_arg("key", &k.key)];
        if !k.modifiers.is_empty() {
            args.push(kv("modifiers", serde_json::to_string(&k.modifiers)?));
        }
        app.call("key", &args)?;
        std::thread::sleep(Duration::from_millis(200));
    } else if let Some(size) = step.resize {
        resize(app, size)?;
    } else if let Some([x, y]) = step.move_to {
        app.call("move", &[kv("x", x), kv("y", y)])?;
    } else if let Some(ms) = step.wait_ms {
        std::thread::sleep(Duration::from_millis(ms));
        app.call("state", &[])?;
    } else if let Some(name) = &step.screenshot {
        return screenshot(o, s, dir, app, name, shots);
    } else if let Some(e) = &step.expect {
        let inspect = app.call("inspect", &[kv("limit", 5000)])?;
        std::fs::write(dir.join(format!("inspect-step{}.json", n + 1)), serde_json::to_string_pretty(&inspect)?)?;
        let ws = tree::widgets(&inspect);
        let found = tree::find(&ws, &e.label, e.role.as_deref());
        if !e.exists {
            return Ok(if found.is_empty() {
                StepOutcome::Done
            } else {
                StepOutcome::Failed(format!("{:?} is on screen but shouldn't be", e.label))
            });
        }
        let Some(w) = found.first() else {
            return Ok(StepOutcome::Failed(format!(
                "no widget labelled {:?}{}",
                e.label,
                e.role.as_ref().map(|r| format!(" ({r})")).unwrap_or_default()
            )));
        };
        if let Some(enabled) = e.enabled
            && w.enabled != enabled
        {
            return Ok(StepOutcome::Failed(format!("{:?} is {}", e.label, if w.enabled { "enabled" } else { "disabled" })));
        }
    } else if let Some(check) = &step.state {
        let state = app.call("state", &[])?;
        let want = match &check.equals {
            Some(v) => serde_json::to_value(v)?,
            None => Value::Null,
        };
        let got = state.pointer(&check.pointer).cloned().unwrap_or(Value::Null);
        if got != want {
            return Ok(StepOutcome::Failed(format!("ui.state{} is {got}, not {want}", check.pointer)));
        }
    } else if let Some(l) = &step.layout {
        let sizes = if l.sizes.is_empty() { vec![None] } else { l.sizes.iter().copied().map(Some).collect() };
        let mut problems = Vec::new();
        for size in sizes {
            if let Some(size) = size {
                resize(app, size)?;
            }
            let window = window(app)?;
            let inspect = app.call("inspect", &[kv("limit", 5000)])?;
            if inspect["truncated"] == true {
                return Ok(StepOutcome::Failed("ui.inspect was truncated at 5000 widgets".into()));
            }
            let tag = format!("{}x{}", window[0] as u32, window[1] as u32);
            std::fs::write(dir.join(format!("inspect-step{}-{tag}.json", n + 1)), serde_json::to_string_pretty(&inspect)?)?;
            let found = tree::layout(&tree::widgets(&inspect), window, &l.allow_overlap, &l.allow_clipped);
            if !found.ok() {
                problems.push(format!("at {tag}: {} clipped, {} overlapping", found.clipped.len(), found.overlaps.len()));
            }
            layouts.push(json!({ "step": n + 1, "window": tag, "findings": found }));
        }
        if !problems.is_empty() {
            return Ok(StepOutcome::Failed(format!("layout: {}", problems.join("; "))));
        }
    } else if let Some(skip) = &step.skip_if {
        let inspect = app.call("inspect", &[kv("limit", 5000)])?;
        let present = !tree::find(&tree::widgets(&inspect), &skip.label, None).is_empty();
        if present == skip.present {
            return Ok(StepOutcome::Skip(skip.reason.clone()));
        }
    }
    Ok(StepOutcome::Done)
}

/// Where the baselines of this machine's setup are compared: the setup is recorded beside them.
fn setup_of(app: &App) -> Result<Value> {
    let state = app.call("state", &[])?;
    Ok(json!({ "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "pixels_per_point": state["window"]["pixels_per_point"] }))
}

/// One screenshot, retried when the app couldn't draw it in time: a window another one covers
/// isn't drawn until something wakes it, and the state call does.
fn capture(app: &App, out: &Path) -> Result<()> {
    let mut last = None;
    for _ in 0..3 {
        match app.call_out("screenshot", &[], Some(out)) {
            Ok(_) => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(1000));
        let _ = app.call("state", &[]);
    }
    Err(last.unwrap_or_else(|| anyhow!("ui.screenshot failed")))
}

/// A screenshot of a settled window: taken again until two in a row are the same (a scroll bar
/// fading out or a notice timing out would otherwise make runs differ), at most five times.
fn settled_capture(app: &App, out: &Path) -> Result<u32> {
    let previous = out.with_extension("previous.png");
    capture(app, &previous)?;
    for attempt in 1..5 {
        std::thread::sleep(Duration::from_millis(500));
        capture(app, out)?;
        let same = matches!((image::read_png(out), image::read_png(&previous)), (Ok(a), Ok(b)) if image::compare(&a, &b, None).different == 0);
        if same {
            let _ = std::fs::remove_file(&previous);
            return Ok(attempt);
        }
        std::fs::rename(out, &previous)?;
    }
    std::fs::rename(&previous, out)?;
    Ok(5)
}

fn screenshot(o: &Options, s: &Scenario, dir: &Path, app: &App, name: &str, shots: &mut Vec<Value>) -> Result<StepOutcome> {
    // Two frames for anything a previous step started.
    std::thread::sleep(Duration::from_millis(300));
    let shot = dir.join(format!("{name}.png"));
    let captures = settled_capture(app, &shot)?;
    let inspect = app.call("inspect", &[kv("limit", 5000)])?;
    std::fs::write(dir.join(format!("{name}.inspect.json")), serde_json::to_string_pretty(&inspect)?)?;
    let baselines = o.baselines.join(&s.name);
    let baseline = baselines.join(format!("{name}.png"));
    let manifest = baselines.join("setup.json");
    let setup = setup_of(app)?;
    // Five captures with no two alike: the window never settled; say so beside the result.
    let mut entry = json!({
        "name": name,
        "path": shot.display().to_string(),
        "inspect": dir.join(format!("{name}.inspect.json")).display().to_string(),
        "settled": captures < 5,
    });
    if o.update_baselines {
        std::fs::create_dir_all(&baselines)?;
        std::fs::copy(&shot, &baseline)?;
        std::fs::write(&manifest, serde_json::to_string_pretty(&setup)?)?;
        entry["baseline"] = json!("updated");
        shots.push(entry);
        return Ok(StepOutcome::Done);
    }
    if !baseline.is_file() {
        entry["baseline"] = json!("missing (record one with --update-baselines)");
        shots.push(entry);
        return Ok(StepOutcome::Done);
    }
    let recorded: Value = std::fs::read_to_string(&manifest).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    if recorded != setup {
        entry["baseline"] = json!(format!("skipped: recorded on a different setup ({recorded} here {setup})"));
        shots.push(entry);
        return Ok(StepOutcome::Done);
    }
    let now = image::read_png(&shot)?;
    let base = image::read_png(&baseline)?;
    let mut diff = image::Rgba { width: 0, height: 0, pixels: Vec::new() };
    let c = image::compare(&now, &base, Some(&mut diff));
    entry["different_pixels"] = json!(c.different);
    entry["different_ratio"] = json!(c.ratio());
    if c.matches() {
        entry["baseline"] = json!("matches");
        shots.push(entry);
        Ok(StepOutcome::Done)
    } else {
        let diff_path = dir.join(format!("{name}.diff.png"));
        if c.same_size {
            image::write_png(&diff_path, &diff)?;
            entry["diff"] = json!(diff_path.display().to_string());
        }
        entry["baseline"] = json!("differs");
        shots.push(entry);
        Ok(StepOutcome::Failed(if c.same_size {
            format!(
                "screenshot {name}: {:.2} % of pixels differ from the baseline (at most {:.1} %)",
                c.ratio() * 100.0,
                image::MAX_DIFFERENT * 100.0
            )
        } else {
            format!("screenshot {name}: {}x{} but the baseline is {}x{}", now.width, now.height, base.width, base.height)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_baselines_is_refused_under_ci() {
        // Only checked when CI is set; set it for this parse alone would race other tests, so
        // test the rule through the same condition `parse` uses.
        let ci = under_ci();
        let r = parse(&["--update-baselines".into(), "x.toml".into()]);
        assert_eq!(r.is_err(), ci);
        assert!(parse(&["--nope".into()]).is_err());
        assert!(parse(&["--out".into()]).is_err());
    }

    #[test]
    fn ci_counts_only_when_set_to_something_true() {
        // The rule itself, without touching the process environment other tests read.
        let rule = |v: &str| !v.is_empty() && v != "false" && v != "0";
        assert!(rule("true") && rule("1"));
        assert!(!rule("") && !rule("false") && !rule("0"));
    }

    #[test]
    fn only_a_value_the_app_does_not_offer_is_skipped() {
        assert!(is_refused_value("ui.set key=language value=de: pdfcraft-cli: language must be one of auto, en"));
        assert!(!is_refused_value("ui.set key=language value=de: pdfcraft-cli: connection refused"));
        assert!(!is_refused_value("ui.set: the app didn't answer within 40 s"));
        assert!(!is_refused_value("pdfcraft-cli: ui.set: the reply isn't JSON"));
    }

    #[test]
    fn output_folders_are_made_absolute() {
        let o = parse(&["--out".into(), "rel-out".into(), "--baselines".into(), "rel-base".into(), "x.toml".into()]).unwrap();
        assert!(o.out.is_absolute() && o.baselines.is_absolute());
    }

    #[test]
    fn values_that_read_as_json_are_sent_as_text() {
        assert_eq!(text_arg("value", "110"), "value=\"110\"");
        assert_eq!(text_arg("value", "true"), "value=\"true\"");
        assert_eq!(text_arg("value", "dark"), "value=dark");
    }
}
