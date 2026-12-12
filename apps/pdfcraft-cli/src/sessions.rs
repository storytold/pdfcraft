//! The only place the CLI builds an engine session or an automation host (#5054).
//!
//! `Session::new()` starts with no administrator's lock, so a command that built its own would
//! run a form's scripts on a machine whose administrator turned them off. Every command takes its
//! session from here instead; `tests/it/policy_sessions.rs` fails if another file builds one.
//! An engine helper that opens a document itself and takes a `javascript: bool` (such as
//! `pdfcraft_engine::ocr::recognize_file`) is passed `policy_session().javascript()`, never `true`.

/// A session that honours the machine's administrator policy for JavaScript: opening an XFA
/// form or applying an edit runs no document scripts where an administrator turned them off.
pub(crate) fn policy_session() -> pdfcraft_engine::Session {
    let mut s = pdfcraft_engine::Session::new();
    s.set_javascript_lock(pdfcraft_automation::admin_javascript_lock());
    s
}

/// A session that runs none of a document's scripts, whatever the policy says: for inspecting
/// an untrusted file.
pub(crate) fn scriptless_session() -> pdfcraft_engine::Session {
    let mut s = pdfcraft_engine::Session::new();
    s.set_javascript(false);
    s
}

/// The automation host for `run`, `batch` and `mcp`, under the machine's administrator policy.
pub(crate) fn policy_automation() -> pdfcraft_automation::Automation {
    pdfcraft_automation::Automation::new().with_javascript_lock(pdfcraft_automation::admin_javascript_lock())
}
