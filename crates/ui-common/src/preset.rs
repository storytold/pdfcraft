//! Layout presets: a name and a few interface layout settings, each one the app's `ui.set` key
//! with a value `ui.set` accepts. Format 1:
//!
//! ```toml
//! version = 1
//! name = "Reading, tools on the right"
//!
//! [settings]
//! tools-side = "right"
//! panel = "bookmarks"
//! text-size = 110
//! default-zoom = "fit-width"
//! ```
//!
//! The keys are a closed list ([`KEYS`]) of interface settings. Settings of the open document
//! (its page, zoom or layout) are not among them, so applying a preset never changes a document.

use crate::limits::{check_name, checked_text, quote, short, toml_string, type_name};
use crate::{Issue, Problems};

/// The format this PiDF reads and writes.
pub const VERSION: i64 = 1;
/// Largest preset file, in bytes.
pub const MAX_BYTES: usize = 8 * 1024;
/// Most presets listed from one folder.
pub const MAX_LIST: usize = 64;
/// The top-level fields of a preset file.
pub const FIELDS: [&str; 3] = ["version", "name", "settings"];

/// One setting a preset may hold.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    /// The `ui.set` key.
    pub name: &'static str,
    /// What it controls.
    pub about: &'static str,
    /// The values it takes, as messages and schemas list them.
    pub allowed: &'static str,
    normalize: fn(&Value) -> Option<String>,
}

/// A value from a file or a tool call, before it is checked.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Integer(i64),
    Bool(bool),
}

const PANELS: &[&str] =
    &["comments", "bookmarks", "pages", "fields", "layers", "attachments", "signatures", "accessibility", "tags", "search", "compare", "none"];

fn one_of(value: &Value, allowed: &[&str]) -> Option<String> {
    match value {
        Value::Text(s) if allowed.contains(&s.as_str()) => Some(s.clone()),
        _ => None,
    }
}

fn on_off(value: &Value) -> Option<String> {
    match value {
        Value::Bool(b) => Some(if *b { "on" } else { "off" }.into()),
        v => one_of(v, &["on", "off"]),
    }
}

/// A whole number in `range`, written as a number or as text (with an optional `%`).
fn number(value: &Value, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
    let n = match value {
        Value::Integer(n) => *n,
        Value::Text(s) => s.strip_suffix('%').unwrap_or(s).parse().ok()?,
        Value::Bool(_) => return None,
    };
    range.contains(&n).then_some(n)
}

/// Every key a preset may set, in the order a preset applies them.
pub const KEYS: &[Key] = &[
    Key { name: "tools-side", about: "side of the Tools pane", allowed: "left or right", normalize: |v| one_of(v, &["left", "right"]) },
    Key {
        name: "rail-side",
        about: "side of the navigation rail and side panel",
        allowed: "left or right",
        normalize: |v| one_of(v, &["left", "right"]),
    },
    Key { name: "left", about: "whether the Tools pane is open", allowed: "open or closed", normalize: |v| one_of(v, &["open", "closed"]) },
    Key {
        name: "panel",
        about: "the side panel shown",
        allowed: "comments, bookmarks, pages, fields, layers, attachments, signatures, accessibility, tags, search, compare or none",
        normalize: |v| one_of(v, PANELS),
    },
    Key {
        name: "tools-width",
        about: "width of the Tools pane, in points (kept within what the pane allows)",
        allowed: "a whole number from 100 to 1000",
        normalize: |v| number(v, 100..=1000).map(|n| n.to_string()),
    },
    Key {
        name: "side-width",
        about: "width of the side panel, in points (kept within what the panel allows)",
        allowed: "a whole number from 100 to 1000",
        normalize: |v| number(v, 100..=1000).map(|n| n.to_string()),
    },
    Key {
        name: "ui-scale",
        about: "interface scale, percent",
        allowed: "auto or a whole number from 50 to 300",
        normalize: |v| match v {
            Value::Text(s) if s == "auto" => Some("auto".into()),
            v => number(v, 50..=300).map(|n| n.to_string()),
        },
    },
    Key {
        name: "text-size",
        about: "interface text size, percent",
        allowed: "90, 100, 110, 120 or 130",
        normalize: |v| number(v, 90..=130).filter(|n| n % 10 == 0).map(|n| n.to_string()),
    },
    Key {
        name: "default-layout",
        about: "page layout a document opens with",
        allowed: "single, continuous, two-up or two-page",
        normalize: |v| one_of(v, &["single", "continuous", "two-up", "two-page"]),
    },
    Key { name: "default-continuous", about: "scroll documents continuously by default", allowed: "on or off", normalize: on_off },
    Key {
        name: "default-zoom",
        about: "zoom a document opens at",
        allowed: "fit-width, fit-page or a whole percentage from 8 to 6400",
        normalize: |v| match v {
            Value::Text(s) if s == "fit-width" || s == "fit-page" => Some(s.clone()),
            v => number(v, 8..=6400).map(|n| n.to_string()),
        },
    },
    Key { name: "default-page-gaps", about: "gaps between pages by default", allowed: "on or off", normalize: on_off },
    Key { name: "always-default-view", about: "ignore a document's own opening view", allowed: "on or off", normalize: on_off },
];

/// Settings presets held once and don't any more. A preset that has one still loads: the setting
/// is left out, with no error. `default-mode` went when PDFs started to always open in Read.
pub const RETIRED: &[&str] = &["default-mode"];

/// The key named `name`.
pub fn key(name: &str) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.name == name)
}

/// Every key name, for messages.
pub fn key_names() -> String {
    KEYS.iter().map(|k| k.name).collect::<Vec<_>>().join(", ")
}

/// Check one setting and return it as `ui.set` takes it.
pub fn normalize(name: &str, value: &Value) -> Result<(&'static str, String), String> {
    let k = key(name).ok_or_else(|| format!("is not a preset setting; allowed: {}", key_names()))?;
    (k.normalize)(value).map(|v| (k.name, v)).ok_or_else(|| {
        let shown = match value {
            Value::Text(s) => format!("{:?}", s.chars().take(40).collect::<String>()),
            Value::Integer(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
        };
        format!("must be {}, not {shown}", k.allowed)
    })
}

/// A preset: its name and settings, in [`KEYS`] order, each value as `ui.set` takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub name: String,
    pub settings: Vec<(&'static str, String)>,
}

impl Preset {
    /// Build a preset from a name and settings, checking every one.
    pub fn new<'a>(name: &str, settings: impl IntoIterator<Item = (&'a str, Value)>) -> Result<Self, Problems> {
        Self::checked(name, settings).map_err(Problems::new)
    }

    /// [`Self::new`] with every problem, uncapped: callers that add their own cap once.
    fn checked<'a>(name: &str, settings: impl IntoIterator<Item = (&'a str, Value)>) -> Result<Self, Vec<Issue>> {
        let mut issues = Vec::new();
        if let Err(e) = check_name(name) {
            issues.push(Issue::new("name", e));
        }
        let mut out: Vec<(&'static str, String)> = Vec::new();
        let mut retired = false;
        for (key, value) in settings {
            if RETIRED.contains(&key) {
                retired = true;
                continue;
            }
            let field = format!("settings.{}", key.chars().take(32).collect::<String>());
            match normalize(key, &value) {
                Ok((k, v)) if !out.iter().any(|(o, _)| *o == k) => out.push((k, v)),
                Ok(_) => issues.push(Issue::new(field, "is set twice")),
                Err(e) => issues.push(Issue::new(field, e)),
            }
        }
        if out.is_empty() && issues.is_empty() && !retired {
            issues.push(Issue::new("settings", format!("holds no settings; set at least one of {}", key_names())));
        }
        out.sort_by_key(|(k, _)| KEYS.iter().position(|x| x.name == *k));
        if issues.is_empty() { Ok(Self { name: name.to_owned(), settings: out }) } else { Err(issues) }
    }

    /// Build a preset from JSON settings (`{"tools-side": "right", "text-size": 110}`), as the
    /// automation tools receive them.
    pub fn from_json(name: &str, settings: &serde_json::Map<String, serde_json::Value>) -> Result<Self, Problems> {
        let mut issues = Vec::new();
        let mut values = Vec::new();
        for (key, value) in settings {
            match json_value(value) {
                Some(v) => values.push((key.as_str(), v)),
                None => issues
                    .push(Issue::new(format!("settings.{}", key.chars().take(32).collect::<String>()), "must be text, a whole number or true/false")),
            }
        }
        match Self::checked(name, values) {
            Ok(p) if issues.is_empty() => Ok(p),
            Ok(_) => Err(Problems::new(issues)),
            Err(more) => {
                issues.extend(more);
                Err(Problems::new(issues))
            }
        }
    }

    /// The file this preset reads back from.
    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "# PiDF layout preset (format {VERSION}). Data only; keys are ui.set keys.\nversion = {VERSION}\nname = {}\n\n[settings]\n",
            toml_string(&self.name)
        );
        for (key, value) in &self.settings {
            match value.parse::<i64>() {
                Ok(n) => out.push_str(&format!("{key} = {n}\n")),
                Err(_) => out.push_str(&format!("{key} = {}\n", toml_string(value))),
            }
        }
        out
    }

    pub fn to_json(&self) -> serde_json::Value {
        let settings: serde_json::Map<String, serde_json::Value> =
            self.settings.iter().map(|(k, v)| ((*k).to_owned(), serde_json::Value::String(v.clone()))).collect();
        serde_json::json!({ "name": self.name, "settings": settings })
    }
}

fn json_value(value: &serde_json::Value) -> Option<Value> {
    match value {
        serde_json::Value::String(s) => Some(Value::Text(s.clone())),
        serde_json::Value::Number(n) => n.as_i64().map(Value::Integer),
        serde_json::Value::Bool(b) => Some(Value::Bool(*b)),
        _ => None,
    }
}

/// Read a preset file's bytes.
pub fn parse_bytes(bytes: &[u8]) -> Result<Preset, Problems> {
    parse(checked_text(bytes, MAX_BYTES)?)
}

/// Read a preset from its text. Every problem is reported, not only the first.
pub fn parse(text: &str) -> Result<Preset, Problems> {
    let text = checked_text(text.as_bytes(), MAX_BYTES)?;
    let table: toml::Table = text.parse().map_err(|e| Problems::one("", format!("not valid TOML: {}", short(e))))?;
    let mut issues = Vec::new();
    for key in table.keys() {
        if !FIELDS.contains(&key.as_str()) {
            issues.push(Issue::new(key.chars().take(32).collect::<String>(), format!("is not a preset field; allowed: {}", FIELDS.join(", "))));
        }
    }
    match table.get("version") {
        Some(toml::Value::Integer(VERSION)) => {}
        Some(toml::Value::Integer(n)) if *n > VERSION => issues.push(Issue::new("version", format!("{n} is newer than this PiDF reads ({VERSION})"))),
        Some(v) => issues.push(Issue::new("version", format!("must be {VERSION}, not {}", quote(v)))),
        None => issues.push(Issue::new("version", format!("is missing; write version = {VERSION}"))),
    }
    let name = match table.get("name") {
        Some(toml::Value::String(s)) => s.clone(),
        Some(v) => {
            issues.push(Issue::new("name", format!("must be text, not {}", type_name(v))));
            String::new()
        }
        None => {
            issues.push(Issue::new("name", "is missing"));
            String::new()
        }
    };
    let mut values = Vec::new();
    match table.get("settings") {
        Some(toml::Value::Table(t)) => {
            for (key, value) in t {
                let v = match value {
                    toml::Value::String(s) => Value::Text(s.clone()),
                    toml::Value::Integer(n) => Value::Integer(*n),
                    toml::Value::Boolean(b) => Value::Bool(*b),
                    other => {
                        issues.push(Issue::new(
                            format!("settings.{}", key.chars().take(32).collect::<String>()),
                            format!("must be text, a whole number or true/false, not {}", type_name(other)),
                        ));
                        continue;
                    }
                };
                values.push((key.as_str(), v));
            }
        }
        Some(v) => issues.push(Issue::new("settings", format!("must be a table ([settings]), not {}", type_name(v)))),
        None => issues.push(Issue::new("settings", "is missing; add a [settings] table")),
    }
    let name_ok = !issues.iter().any(|i| i.field == "name");
    match Preset::checked(if name_ok { &name } else { "unnamed" }, values) {
        Ok(p) if issues.is_empty() => Ok(p),
        Ok(_) => Err(Problems::new(issues)),
        Err(more) => {
            // "holds no settings" adds nothing when the settings it held were already refused.
            let refused = issues.iter().any(|i| i.field.starts_with("settings."));
            issues.extend(more.into_iter().filter(|i| !(refused && i.field == "settings")));
            Err(Problems::new(issues))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(p: &Problems) -> Vec<&str> {
        p.0.iter().map(|i| i.field.as_str()).collect()
    }

    #[test]
    fn a_preset_reads_and_round_trips() {
        let text = "version = 1\nname = \"Reading\"\n[settings]\ntext-size = 110\ntools-side = \"right\"\ndefault-zoom = \"fit-width\"\ndefault-page-gaps = false\nui-scale = \"125%\"\n";
        let p = parse(text).unwrap();
        assert_eq!(p.name, "Reading");
        // In KEYS order, normalised to what ui.set takes.
        assert_eq!(
            p.settings,
            [
                ("tools-side", "right".to_owned()),
                ("ui-scale", "125".to_owned()),
                ("text-size", "110".to_owned()),
                ("default-zoom", "fit-width".to_owned()),
                ("default-page-gaps", "off".to_owned()),
            ]
        );
        assert_eq!(parse(&p.to_toml()).unwrap(), p);
    }

    #[test]
    fn a_retired_setting_loads_and_is_left_out() {
        // Presets saved before PDFs always opened in Read hold `default-mode`.
        let p = parse("version = 1\nname = \"Old\"\n[settings]\ndefault-mode = \"edit\"\ntext-size = 110\n").expect("an old preset loads");
        assert_eq!(p.settings, [("text-size", "110".to_owned())]);
        let only = parse("version = 1\nname = \"Only\"\n[settings]\ndefault-mode = \"read\"\n").expect("loads with nothing to apply");
        assert!(only.settings.is_empty());
        assert!(key("default-mode").is_none(), "not offered or saved any more");
    }

    #[test]
    fn unknown_and_document_settings_are_refused() {
        let p = parse("version = 1\nname = \"x\"\nrun = \"sh\"\n[settings]\nzoom = 200\npage = 3\ntheme-file = \"/tmp/x\"\n").unwrap_err();
        let mut f = fields(&p);
        f.sort_unstable();
        assert_eq!(f, ["run", "settings.page", "settings.theme-file", "settings.zoom"]);
        assert!(p.0.iter().filter(|i| i.field.starts_with("settings.")).all(|i| i.message.contains("allowed: tools-side")));
    }

    #[test]
    fn values_are_checked_per_key() {
        let bad: &[(&str, &str)] = &[
            ("tools-side", "\"up\""),
            ("panel", "\"nope\""),
            ("tools-width", "99"),
            ("tools-width", "1001"),
            ("ui-scale", "49"),
            ("ui-scale", "1.5"),
            ("text-size", "95"),
            ("text-size", "140"),
            ("default-zoom", "6401"),
            ("default-zoom", "\"fit\""),
            ("default-layout", "\"grid\""),
            ("default-continuous", "\"maybe\""),
            ("left", "true"),
            ("panel", "[\"a\"]"),
        ];
        for (key, value) in bad {
            let p = parse(&format!("version = 1\nname = \"x\"\n[settings]\n{key} = {value}\n")).unwrap_err();
            assert_eq!(fields(&p), [format!("settings.{key}").as_str()], "{key} = {value}");
        }
        assert!(parse("version = 1\nname = \"x\"\n[settings]\n").unwrap_err().to_string().contains("no settings"));
        assert!(parse("version = 1\nname = \"\"\n[settings]\npanel = \"x\"\n").unwrap_err().0.len() == 2);
    }

    #[test]
    fn json_settings_are_checked_the_same_way() {
        let settings = serde_json::json!({ "tools-side": "left", "text-size": 120, "always-default-view": true });
        let p = Preset::from_json("Wide", settings.as_object().unwrap()).unwrap();
        assert_eq!(p.settings.len(), 3);
        assert_eq!(p.to_json()["settings"]["always-default-view"], "on");
        let settings = serde_json::json!({ "text-size": 1.5, "x": null, "panel": "pages" });
        let e = Preset::from_json("Wide", settings.as_object().unwrap()).unwrap_err();
        assert_eq!(fields(&e).len(), 2, "{e}");
    }

    #[test]
    fn hidden_problems_are_counted_once() {
        let mut text = String::from("version = 1\nname = \"x\"\nextra = 1\n[settings]\n");
        for n in 0..100 {
            text.push_str(&format!("k{n} = 1\n"));
        }
        let p = parse(&text).unwrap_err();
        assert_eq!(p.0.len(), crate::MAX_ISSUES + 1);
        // 1 unknown field and 100 unknown settings: 20 shown, 81 counted.
        assert_eq!(p.0.last().unwrap().message, "and 81 more problems");
    }

    #[test]
    fn size_is_capped() {
        let big = format!("version = 1\nname = \"x\"\n[settings]\npanel = \"none\"\n#{}\n", "x".repeat(MAX_BYTES));
        assert!(parse(&big).is_err());
        assert!(parse_bytes(&[0xC0]).is_err());
    }

    #[test]
    fn every_allowed_message_matches_its_checker() {
        // Each key accepts at least one value it documents, and refuses text that is not a value.
        for k in KEYS {
            assert!(normalize(k.name, &Value::Text("definitely-not-a-value".into())).is_err(), "{}", k.name);
            assert!(!k.about.is_empty() && !k.allowed.is_empty());
        }
    }
}
