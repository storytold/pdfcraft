//! Theme files: a name, a built-in base (Light or Dark) and overrides of some of its colours and
//! its corner radius. Format 1:
//!
//! ```toml
//! version = 1             # required
//! name = "Night owl"      # required, 1-64 characters, one plain line
//! base = "dark"           # required: "light" or "dark"
//! radius = 4              # optional, a whole number of points from 0 to 12
//!
//! [colors]                # optional; any of palette::KEYS, each "#RRGGBB"
//! accent = "#4B8BF5"
//! page_shadow = "#00000078"   # the one colour that may be "#RRGGBBAA"
//! ```
//!
//! Anything else is refused: unknown fields, other colour notations, decimals, larger files
//! ([`MAX_BYTES`]). After the overrides are applied, text and icons must stay readable on the
//! surfaces they are drawn on ([`RULES`]). [`ThemeSpec::resolve`] moves a colour that falls short
//! towards black or white until it reads, and reports each change as a [`Correction`]; a theme
//! no such change can fix is refused. Low contrast is never applied silently.

use crate::color::{Rgba, contrast};
use crate::limits::{check_name, checked_text, quote, short, toml_string, type_name};
use crate::palette::{self, Base, Palette};
use crate::{Issue, Problems};

/// The format this PdfCraft reads and writes.
pub const VERSION: i64 = 1;
/// Largest theme file, in bytes.
pub const MAX_BYTES: usize = 16 * 1024;
/// The top-level fields of a theme file.
pub const FIELDS: [&str; 5] = ["version", "name", "base", "radius", "colors"];

/// Ratio body text needs (WCAG 2 AA, normal text).
pub const TEXT_RATIO: f32 = 4.5;
/// Ratio icons and large text need (WCAG 2 AA, non-text and large text).
pub const ICON_RATIO: f32 = 3.0;

/// One readability rule: `fg` drawn on `bg` needs at least `min`. `"white"` as `fg` is the label
/// of a primary button, which is always white on the accent.
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    pub fg: &'static str,
    pub bg: &'static str,
    pub min: f32,
}

const fn r(fg: &'static str, bg: &'static str, min: f32) -> Rule {
    Rule { fg, bg, min }
}

/// The pairs the interface draws through its tokens, and the contrast each needs. `accent_soft`
/// is a background too: notice bars (`canvas/bars.rs`) and the Tools pane's planned-tool note
/// put text and accent icons on it. Both built-in palettes meet all of
/// them (`builtins_need_no_correction`).
pub const RULES: &[Rule] = &[
    r("text", "chrome", TEXT_RATIO),
    r("text", "panel", TEXT_RATIO),
    r("text", "card", TEXT_RATIO),
    r("text", "pasteboard", TEXT_RATIO),
    r("text", "titlebar", TEXT_RATIO),
    r("text", "field", TEXT_RATIO),
    r("text", "hover", TEXT_RATIO),
    r("text", "pressed", TEXT_RATIO),
    r("text", "selected", TEXT_RATIO),
    r("text", "accent_soft", TEXT_RATIO),
    r("text_muted", "chrome", TEXT_RATIO),
    r("text_muted", "panel", TEXT_RATIO),
    r("text_muted", "card", TEXT_RATIO),
    r("text_muted", "pasteboard", TEXT_RATIO),
    r("text_muted", "selected", TEXT_RATIO),
    r("text_faint", "chrome", TEXT_RATIO),
    r("text_faint", "panel", TEXT_RATIO),
    r("text_faint", "card", TEXT_RATIO),
    r("text_faint", "pasteboard", TEXT_RATIO),
    r("accent_text", "chrome", TEXT_RATIO),
    r("accent_text", "panel", TEXT_RATIO),
    r("accent_text", "card", TEXT_RATIO),
    r("accent_text", "selected", ICON_RATIO),
    r("accent_text", "accent_soft", ICON_RATIO),
    r("icon", "chrome", ICON_RATIO),
    r("icon", "panel", ICON_RATIO),
    r("icon", "card", ICON_RATIO),
    r("icon", "titlebar", ICON_RATIO),
    r("icon", "accent_soft", ICON_RATIO),
    r("white", "accent", ICON_RATIO),
];

/// What a theme file says, before it is combined with its base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeSpec {
    pub name: String,
    pub base: Base,
    pub radius: Option<u8>,
    /// The colours the file sets, in [`palette::KEYS`] order.
    pub colors: Vec<(&'static str, Rgba)>,
}

/// A colour [`ThemeSpec::resolve`] changed so that it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Correction {
    /// The colour that was changed.
    pub key: &'static str,
    /// The surface (or, for the accent, the white label) it fell short against, the worst one.
    pub against: &'static str,
    /// Its contrast there before, and the ratio needed.
    pub ratio: f32,
    pub needed: f32,
    pub from: Rgba,
    pub to: Rgba,
}

impl Correction {
    pub fn message(&self) -> String {
        format!(
            "{} {} against {} was {:.2}:1, below {:.1}:1; using {}",
            self.key,
            self.from.hex(),
            self.against,
            self.ratio,
            self.needed,
            self.to.hex()
        )
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "key": self.key,
            "against": self.against,
            "ratio": (self.ratio * 100.0).round() / 100.0,
            "needed": self.needed,
            "from": self.from.hex(),
            "to": self.to.hex(),
            "message": self.message(),
        })
    }
}

/// A theme ready to draw: its base with the overrides and any corrections applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub spec: ThemeSpec,
    pub palette: Palette,
    pub radius: u8,
    pub corrections: Vec<Correction>,
}

impl Theme {
    /// The built-in theme for `base`, as a theme.
    pub fn builtin(base: Base) -> Self {
        let name = match base {
            Base::Light => "Light",
            Base::Dark => "Dark",
        };
        Self {
            spec: ThemeSpec { name: name.into(), base, radius: None, colors: Vec::new() },
            palette: Palette::builtin(base),
            radius: palette::DEFAULT_RADIUS,
            corrections: Vec::new(),
        }
    }

    /// The spec with the corrected colours written in, so saving it gives a file that needs no
    /// correction.
    pub fn corrected_spec(&self) -> ThemeSpec {
        let mut spec = self.spec.clone();
        for c in &self.corrections {
            match spec.colors.iter_mut().find(|(k, _)| *k == c.key) {
                Some(slot) => slot.1 = c.to,
                None => spec.colors.push((c.key, c.to)),
            }
        }
        spec.colors.sort_by_key(|(k, _)| palette::KEYS.iter().position(|x| x == k));
        spec
    }

    /// Every colour, the radius and what changed, as the automation tools report a theme.
    pub fn to_json(&self) -> serde_json::Value {
        let colors: serde_json::Map<String, serde_json::Value> =
            palette::KEYS.iter().filter_map(|k| Some(((*k).to_owned(), self.palette.get(k)?.hex().into()))).collect();
        serde_json::json!({
            "name": self.spec.name,
            "base": self.spec.base.name(),
            "radius": self.radius,
            "colors": colors,
            "overrides": self.spec.colors.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            "corrections": self.corrections.iter().map(Correction::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Read a theme file's bytes: size, UTF-8, nesting, TOML, then every field.
pub fn parse_bytes(bytes: &[u8]) -> Result<ThemeSpec, Problems> {
    parse(checked_text(bytes, MAX_BYTES)?)
}

/// Read a theme from its text. Every problem is reported, not only the first.
pub fn parse(text: &str) -> Result<ThemeSpec, Problems> {
    let text = checked_text(text.as_bytes(), MAX_BYTES)?;
    let table: toml::Table = text.parse().map_err(|e| Problems::one("", format!("not valid TOML: {}", short(e))))?;
    from_table(&table)
}

/// A theme from JSON (`{"version": 1, "name": …, "base": …, "colors": {…}}`), as the automation
/// tools receive one inline. Checked by exactly the rules a file is.
pub fn from_json(value: &serde_json::Value) -> Result<ThemeSpec, Problems> {
    // JSON null has no TOML form; say so rather than drop the field.
    let nulls: Vec<Issue> = value
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(k, v)| match v {
            serde_json::Value::Null => vec![short_key(k)],
            serde_json::Value::Object(o) if k == "colors" => {
                o.iter().filter(|(_, c)| c.is_null()).map(|(c, _)| format!("colors.{}", short_key(c))).collect()
            }
            _ => Vec::new(),
        })
        .map(|field| Issue::new(field, "must not be null; leave the field out instead"))
        .collect();
    if !nulls.is_empty() {
        return Err(Problems::new(nulls));
    }
    match json_to_toml(value, 0) {
        Some(toml::Value::Table(table)) => from_table(&table),
        _ => Err(Problems::one("", "a theme must be a JSON object of version, name, base, radius and colors, nested at most 8 deep")),
    }
}

/// JSON as TOML values: `null` has no TOML form and is left out; nesting is capped.
fn json_to_toml(value: &serde_json::Value, depth: usize) -> Option<toml::Value> {
    if depth > 8 {
        return None;
    }
    Some(match value {
        serde_json::Value::Null => return None,
        serde_json::Value::Bool(b) => toml::Value::Boolean(*b),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => toml::Value::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        serde_json::Value::String(s) => toml::Value::String(s.clone()),
        serde_json::Value::Array(a) => toml::Value::Array(a.iter().filter_map(|v| json_to_toml(v, depth + 1)).collect()),
        serde_json::Value::Object(o) => {
            let mut t = toml::Table::new();
            for (k, v) in o {
                if v.is_null() {
                    continue;
                }
                t.insert(k.clone(), json_to_toml(v, depth + 1)?);
            }
            toml::Value::Table(t)
        }
    })
}

/// Check every field of a parsed theme.
fn from_table(table: &toml::Table) -> Result<ThemeSpec, Problems> {
    let mut issues = Vec::new();
    for key in table.keys() {
        if !FIELDS.contains(&key.as_str()) {
            issues.push(Issue::new(short_key(key), format!("is not a theme field; allowed: {}", FIELDS.join(", "))));
        }
    }
    match table.get("version") {
        Some(toml::Value::Integer(VERSION)) => {}
        Some(toml::Value::Integer(n)) if *n > VERSION => {
            issues.push(Issue::new("version", format!("{n} is newer than this PdfCraft reads ({VERSION})")))
        }
        Some(v) => issues.push(Issue::new("version", format!("must be {VERSION}, not {}", quote(v)))),
        None => issues.push(Issue::new("version", format!("is missing; write version = {VERSION}"))),
    }
    let name = match table.get("name") {
        Some(toml::Value::String(s)) => match check_name(s) {
            Ok(()) => Some(s.clone()),
            Err(e) => {
                issues.push(Issue::new("name", e));
                None
            }
        },
        Some(v) => {
            issues.push(Issue::new("name", format!("must be text, not {}", type_name(v))));
            None
        }
        None => {
            issues.push(Issue::new("name", "is missing"));
            None
        }
    };
    let base = match table.get("base") {
        Some(toml::Value::String(s)) => Base::parse(s).or_else(|| {
            issues.push(Issue::new("base", format!("must be \"light\" or \"dark\", not {s:?}")));
            None
        }),
        Some(v) => {
            issues.push(Issue::new("base", format!("must be \"light\" or \"dark\", not {}", type_name(v))));
            None
        }
        None => {
            issues.push(Issue::new("base", "is missing; write base = \"light\" or base = \"dark\""));
            None
        }
    };
    let radius = match table.get("radius") {
        None => None,
        Some(toml::Value::Integer(n)) if (0..=i64::from(palette::RADIUS_MAX)).contains(n) => u8::try_from(*n).ok(),
        Some(v) => {
            issues.push(Issue::new("radius", format!("must be a whole number from 0 to {}, not {}", palette::RADIUS_MAX, quote(v))));
            None
        }
    };
    let mut colors = Vec::new();
    match table.get("colors") {
        None => {}
        Some(toml::Value::Table(t)) => {
            for (key, value) in t {
                let field = format!("colors.{}", short_key(key));
                let Some(known) = palette::KEYS.iter().find(|k| **k == key.as_str()) else {
                    issues.push(Issue::new(field, format!("is not a theme colour; allowed: {}", palette::KEYS.join(", "))));
                    continue;
                };
                match value {
                    toml::Value::String(s) => match Rgba::parse(s, palette::allows_alpha(known)) {
                        Ok(c) => colors.push((*known, c)),
                        Err(e) => issues.push(Issue::new(field, e)),
                    },
                    v => issues.push(Issue::new(field, format!("must be a colour in quotes (\"#RRGGBB\"), not {}", type_name(v)))),
                }
            }
        }
        Some(v) => issues.push(Issue::new("colors", format!("must be a table ([colors]), not {}", type_name(v)))),
    }
    colors.sort_by_key(|(k, _)| palette::KEYS.iter().position(|x| x == k));
    match (name, base) {
        (Some(name), Some(base)) if issues.is_empty() => Ok(ThemeSpec { name, base, radius, colors }),
        _ => Err(Problems::new(issues)),
    }
}

/// A key from the file, cut short for messages.
fn short_key(key: &str) -> String {
    let mut out: String = key.chars().take(32).collect();
    if out.len() < key.len() {
        out.push('…');
    }
    out
}

impl ThemeSpec {
    /// The theme to draw: the base, the overrides, then any corrections readability needs.
    /// Refused when a colour cannot be made to read on every surface it is drawn on.
    pub fn resolve(&self) -> Result<Theme, Problems> {
        let mut palette = Palette::builtin(self.base);
        for (key, color) in &self.colors {
            palette.set(key, *color);
        }
        let corrections = correct(&mut palette)?;
        Ok(Theme { spec: self.clone(), palette, radius: self.radius.unwrap_or(palette::DEFAULT_RADIUS), corrections })
    }

    /// The file this spec reads back from, in the canonical layout.
    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "# PdfCraft theme (format {VERSION}). Data only: colours are #RRGGBB, see docs/themes.md.\nversion = {VERSION}\nname = {}\nbase = {}\n",
            toml_string(&self.name),
            toml_string(self.base.name())
        );
        if let Some(radius) = self.radius {
            out.push_str(&format!("radius = {radius}\n"));
        }
        if !self.colors.is_empty() {
            out.push_str("\n[colors]\n");
            for (key, color) in &self.colors {
                out.push_str(&format!("{key} = \"{}\"\n", color.hex()));
            }
        }
        out
    }
}

/// Read and resolve a theme file's bytes.
pub fn load(bytes: &[u8]) -> Result<Theme, Problems> {
    parse_bytes(bytes)?.resolve()
}

/// The pairs in `palette` that fall short, with their ratio.
pub fn shortfalls(palette: &Palette) -> Vec<(Rule, f32)> {
    RULES.iter().filter_map(|rule| ratio(palette, rule).filter(|ratio| *ratio < rule.min).map(|ratio| (*rule, ratio))).collect()
}

fn color_of(palette: &Palette, key: &str) -> Option<Rgba> {
    if key == "white" { Some(Rgba::WHITE) } else { palette.get(key) }
}

fn ratio(palette: &Palette, rule: &Rule) -> Option<f32> {
    Some(contrast(color_of(palette, rule.fg)?, color_of(palette, rule.bg)?))
}

/// Steps from a colour to black or white that a correction tries, smallest first.
const STEPS: u8 = 16;

/// Make every [`RULES`] pair read, changing only foregrounds (and the accent, under its white
/// label): each moves the least it can towards black or white. Backgrounds are what a theme is
/// about, so they are kept.
fn correct(palette: &mut Palette) -> Result<Vec<Correction>, Problems> {
    let mut corrections = Vec::new();
    let mut issues = Vec::new();
    let mut movable: Vec<&'static str> = Vec::new();
    for rule in RULES {
        let key = if rule.fg == "white" { rule.bg } else { rule.fg };
        if !movable.contains(&key) {
            movable.push(key);
        }
    }
    for key in movable {
        let rules: Vec<&Rule> = RULES.iter().filter(|r| r.fg == key || (r.fg == "white" && r.bg == key)).collect();
        let worst = rules
            .iter()
            .filter_map(|rule| ratio(palette, rule).filter(|x| *x < rule.min).map(|x| (*rule, x)))
            .min_by(|a, b| (a.1 / a.0.min).total_cmp(&(b.1 / b.0.min)));
        let Some((rule, before)) = worst else { continue };
        let Some(from) = palette.get(key) else { continue };
        let passes = |p: &Palette| rules.iter().all(|r| ratio(p, r).is_some_and(|x| x >= r.min));
        let mut found = None;
        'steps: for step in 1..=STEPS {
            for target in [Rgba::BLACK, Rgba::WHITE] {
                let candidate = from.lerp(target, f32::from(step) / f32::from(STEPS));
                let mut trial = *palette;
                trial.set(key, candidate);
                if passes(&trial) {
                    found = Some(candidate);
                    break 'steps;
                }
            }
        }
        match found {
            Some(to) => {
                palette.set(key, to);
                let against = if rule.fg == "white" { "the white button label" } else { rule.bg };
                corrections.push(Correction { key, against, ratio: before, needed: rule.min, from, to });
            }
            None => {
                let surfaces: Vec<String> = rules
                    .iter()
                    .map(|r| {
                        let other = if r.fg == "white" { "white" } else { r.bg };
                        format!("{other} {}", color_of(palette, other).map(Rgba::hex).unwrap_or_default())
                    })
                    .collect();
                issues.push(Issue::new(
                    format!("colors.{key}"),
                    format!(
                        "{} cannot be made readable on all of {}: no shade towards black or white reaches {:.1}:1 on each. Make those surfaces all light or all dark",
                        from.hex(),
                        surfaces.join(", "),
                        rule.min
                    ),
                ));
            }
        }
    }
    if issues.is_empty() { Ok(corrections) } else { Err(Problems::new(issues)) }
}

#[cfg(test)]
mod tests;
