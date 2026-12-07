//! pdfcraft-ui-common — interface data that needs no GUI: theme files, layout presets and the
//! colour arithmetic behind them.
//!
//! - **Layer:** L7, GUI-free (`xtask/src/layers.rs` `GUI_FREE`). The desktop app turns what is
//!   here into egui styles; the automation tools (`pdfcraft-cli run`, MCP) and the web build use
//!   it as it is, so it must never depend on a UI toolkit.
//! - **Data only.** A theme or preset file holds colours, numbers, names and a closed set of
//!   layout settings. Neither format has a field for a path, a URL, a command or code, and
//!   nothing here reads the network.
//! - **Hostile input.** Every reader caps the bytes it reads, the nesting it parses and the
//!   length of every string, and returns [`Problems`] that name the field and say what is
//!   allowed. Nothing here panics on input.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod color;
pub mod palette;
pub mod preset;
pub mod theme;

mod limits;

pub use limits::{NAME_MAX, check_name, read_capped};

/// One thing wrong with a theme or preset: the field (`colors.text`, `settings.panel`, or empty
/// for the file as a whole) and what is wrong with it, in words a person or an agent can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub field: String,
    pub message: String,
}

impl Issue {
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self { field: field.into(), message: message.into() }
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.field.is_empty() { f.write_str(&self.message) } else { write!(f, "{}: {}", self.field, self.message) }
    }
}

/// Everything wrong with a file, all at once, so it can be fixed in one pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problems(pub Vec<Issue>);

/// Most problems reported for one file. A hostile file can hold thousands of bad keys; the
/// first ones say what to fix, the rest are counted.
pub const MAX_ISSUES: usize = 20;

impl Problems {
    /// The problems found, at most [`MAX_ISSUES`] of them and then how many more there are.
    pub fn new(mut issues: Vec<Issue>) -> Self {
        if issues.len() > MAX_ISSUES {
            let more = issues.len() - MAX_ISSUES;
            issues.truncate(MAX_ISSUES);
            issues.push(Issue::new("", format!("and {more} more problems")));
        }
        Self(issues)
    }

    pub fn one(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self(vec![Issue::new(field, message)])
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(self.0.iter().map(|i| serde_json::json!({ "field": i.field, "message": i.message })).collect())
    }
}

impl std::fmt::Display for Problems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (n, issue) in self.0.iter().enumerate() {
            if n > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{issue}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Problems {}
