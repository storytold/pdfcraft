//! The scenario format (`xtask/ui-check/scenarios/*.toml`, or the same as JSON).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// A scenario file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The window size the run starts at, in points.
    #[serde(default = "default_window")]
    pub window: [u32; 2],
    /// `text` (a generated three-page PDF) or `none` (start at Home).
    #[serde(default = "default_fixture")]
    pub fixture: String,
    /// A theme file, relative to the scenario file. Copied into the run's folder and drawn with
    /// `ui.set theme-file` before the steps.
    #[serde(default)]
    pub theme_file: Option<PathBuf>,
    #[serde(default, rename = "step")]
    pub steps: Vec<Step>,
}

fn default_window() -> [u32; 2] {
    [1280, 800]
}

fn default_fixture() -> String {
    "text".into()
}

/// One step: exactly one action.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// `ui.set`.
    pub set: Option<Set>,
    /// `ui.command` with a registry id.
    pub command: Option<String>,
    /// `ui.click` by widget label, id or point.
    pub click: Option<Click>,
    /// `ui.key`.
    pub key: Option<Key>,
    /// `ui.resize` to `[width, height]`.
    pub resize: Option<[u32; 2]>,
    /// `ui.move` (hover) to `[x, y]`.
    #[serde(rename = "move")]
    pub move_to: Option<[f32; 2]>,
    /// Wait this many milliseconds (at most 5000), for animations to settle.
    pub wait_ms: Option<u64>,
    /// Take a screenshot with this name, save the `ui.inspect` tree beside it and compare it with
    /// its baseline.
    pub screenshot: Option<String>,
    /// Assert on the `ui.inspect` tree.
    pub expect: Option<Expect>,
    /// Assert on `ui.state`.
    pub state: Option<StateCheck>,
    /// Check for overlapping and clipped widgets at each window size.
    pub layout: Option<LayoutCheck>,
    /// Skip the rest of the scenario, with a reason, when a widget with this exact label is (or
    /// isn't) on screen: a build without translations still shows English after `language`.
    pub skip_if: Option<SkipIf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Set {
    pub key: String,
    pub value: String,
    /// When the app refuses the value as one it doesn't offer ("… must be one of …", as a build
    /// without translations answers `language`), skip the rest of the scenario with this reason
    /// instead of failing. Any other error still fails.
    pub or_skip: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Click {
    pub label: Option<String>,
    pub id: Option<String>,
    pub at: Option<[f32; 2]>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub key: String,
    #[serde(default)]
    pub modifiers: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// The widget's accessible name (`ui.inspect` `label`), matched exactly.
    pub label: String,
    /// Its role (`Button`, `CheckBox`, …), if it matters.
    pub role: Option<String>,
    /// Whether it must be on screen (default) or must not be.
    #[serde(default = "yes")]
    pub exists: bool,
    pub enabled: Option<bool>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateCheck {
    /// A JSON pointer into `ui.state` (`/theme`, `/theme_file/name`).
    pub pointer: String,
    /// The value it must have; or `null = true` for JSON null (TOML has none).
    pub equals: Option<toml::Value>,
    #[serde(default)]
    pub null: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutCheck {
    /// Window sizes to check at, `[width, height]` in points; empty means the current size.
    #[serde(default)]
    pub sizes: Vec<[u32; 2]>,
    /// Labels allowed to overlap something (drawn on purpose over another widget).
    #[serde(default)]
    pub allow_overlap: Vec<String>,
    /// Labels allowed to be cut off by the window (a strip that scrolls).
    #[serde(default)]
    pub allow_clipped: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipIf {
    pub label: String,
    #[serde(default = "yes")]
    pub present: bool,
    pub reason: String,
}

impl Step {
    /// What the step does, for the report.
    pub fn action(&self) -> &'static str {
        let named: [(&'static str, bool); 12] = [
            ("set", self.set.is_some()),
            ("command", self.command.is_some()),
            ("click", self.click.is_some()),
            ("key", self.key.is_some()),
            ("resize", self.resize.is_some()),
            ("move", self.move_to.is_some()),
            ("wait_ms", self.wait_ms.is_some()),
            ("screenshot", self.screenshot.is_some()),
            ("expect", self.expect.is_some()),
            ("state", self.state.is_some()),
            ("layout", self.layout.is_some()),
            ("skip_if", self.skip_if.is_some()),
        ];
        named.iter().find(|(_, on)| *on).map_or("nothing", |(n, _)| n)
    }

    fn count(&self) -> usize {
        [
            self.set.is_some(),
            self.command.is_some(),
            self.click.is_some(),
            self.key.is_some(),
            self.resize.is_some(),
            self.move_to.is_some(),
            self.wait_ms.is_some(),
            self.screenshot.is_some(),
            self.expect.is_some(),
            self.state.is_some(),
            self.layout.is_some(),
            self.skip_if.is_some(),
        ]
        .iter()
        .filter(|on| **on)
        .count()
    }
}

/// A screenshot name is used as a file name: letters, digits, `-` and `_` only.
fn check_name(what: &str, name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        bail!("{what} {name:?} must be 1-64 letters, digits, - or _ (it names files)");
    }
    Ok(())
}

impl Scenario {
    /// Read a scenario from `.toml` or `.json` and check it.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let scenario: Self = match path.extension().and_then(|e| e.to_str()) {
            Some("json") => serde_json::from_str(&text).with_context(|| format!("{}", path.display()))?,
            _ => toml::from_str(&text).with_context(|| format!("{}", path.display()))?,
        };
        scenario.check().with_context(|| format!("{}", path.display()))?;
        Ok(scenario)
    }

    pub fn check(&self) -> Result<()> {
        if self.version != 1 {
            bail!("version must be 1, not {}", self.version);
        }
        check_name("name", &self.name)?;
        if !["text", "none"].contains(&self.fixture.as_str()) {
            bail!("fixture must be \"text\" or \"none\", not {:?}", self.fixture);
        }
        for (n, step) in self.steps.iter().enumerate() {
            match step.count() {
                1 => {}
                0 => bail!("step {}: has no action", n + 1),
                k => bail!("step {}: has {k} actions; give one per step", n + 1),
            }
            if let Some(name) = &step.screenshot {
                check_name(&format!("step {}: screenshot", n + 1), name)?;
            }
            if step.wait_ms.is_some_and(|ms| ms > 5000) {
                bail!("step {}: wait_ms is at most 5000", n + 1);
            }
            if let Some(c) = &step.click
                && [c.label.is_some(), c.id.is_some(), c.at.is_some()].iter().filter(|x| **x).count() != 1
            {
                bail!("step {}: click needs exactly one of label, id or at", n + 1);
            }
            if let Some(s) = &step.state {
                if !s.pointer.starts_with('/') {
                    bail!("step {}: state pointer must start with /", n + 1);
                }
                if s.equals.is_some() == s.null {
                    bail!("step {}: state needs exactly one of equals or null = true", n + 1);
                }
            }
        }
        let shots: Vec<&String> = self.steps.iter().filter_map(|s| s.screenshot.as_ref()).collect();
        for (i, a) in shots.iter().enumerate() {
            if shots[..i].contains(a) {
                bail!("screenshot {a:?} is taken twice; names must be unique in a scenario");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Scenario> {
        let s: Scenario = toml::from_str(text)?;
        s.check()?;
        Ok(s)
    }

    #[test]
    fn a_scenario_reads_with_defaults() {
        let s = parse("version = 1\nname = \"light\"\n[[step]]\nset = { key = \"theme\", value = \"light\" }\n[[step]]\nscreenshot = \"main\"\n")
            .unwrap();
        assert_eq!((s.window, s.fixture.as_str(), s.steps.len()), ([1280, 800], "text", 2));
        assert_eq!(s.steps[1].action(), "screenshot");
    }

    #[test]
    fn unknown_or_doubled_steps_are_refused() {
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\nexplode = true\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\nwait_ms = 1\nscreenshot = \"a\"\n").unwrap_err().to_string().contains("2 actions"));
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\nextra = 1\n").is_err());
        assert!(parse("version = 2\nname = \"x\"\n").is_err());
        assert!(parse("version = 1\nname = \"../x\"\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\nscreenshot = \"../../etc\"\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\nscreenshot = \"a\"\n[[step]]\nscreenshot = \"a\"\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\nwait_ms = 60000\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\n[[step]]\nclick = { label = \"a\", id = \"1\" }\n").is_err());
        assert!(parse("version = 1\nname = \"x\"\nfixture = \"secret.pdf\"\n").is_err());
    }

    #[test]
    fn the_shipped_scenarios_read() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui-check/scenarios");
        let mut n = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            Scenario::load(&path).unwrap();
            n += 1;
        }
        assert!(n >= 7, "the default scenarios are there");
    }
}
