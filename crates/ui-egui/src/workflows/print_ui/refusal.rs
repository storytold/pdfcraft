//! Why a print stopped, and whether the document's own Will Print action had already run.

use std::ops::Deref;

/// A print that was refused or failed. `after_action` is set when the document's Will Print action had run by
/// then, so what it changed stays; the message says so too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintRefusal {
    message: String,
    after_action: bool,
}

impl PrintRefusal {
    /// `reason`, with the disclosure added when `action_ran`.
    pub(super) fn after(reason: String, action_ran: bool) -> Self {
        if action_ran {
            let message = format!("{reason} {}", tl!("The document's own print action has already run, and what it changed stays."));
            Self { message, after_action: true }
        } else {
            Self { message: reason, after_action: false }
        }
    }

    /// Whether the document's own print action had run when this happened.
    pub fn after_action(&self) -> bool {
        self.after_action
    }

    /// What the dialog shows.
    pub fn into_message(self) -> String {
        self.message
    }
}

impl From<String> for PrintRefusal {
    fn from(reason: String) -> Self {
        Self::after(reason, false)
    }
}

impl Deref for PrintRefusal {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for PrintRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
