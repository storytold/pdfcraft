//! Opens an email address in the default email app (#10880).
//!
//! The runtime opens addresses with the `webbrowser` crate, which on Windows runs the program
//! registered for `http` whatever the address is, so a `mailto:` link opened an empty browser
//! window. `ShellExecuteW` picks the program registered for the address's own scheme. It takes the
//! address as one value: no shell and no command line of ours is involved.

use winsafe::prelude::Handle as _;
use winsafe::{HWND, co};

/// Opens `address`, a `mailto:` address from `pdfcraft_engine::links::mail_handler_address`.
pub(super) fn open(address: &str) -> Result<(), String> {
    HWND::NULL.ShellExecute("open", address, None, None, co::SW::SHOWNORMAL).map_err(|error| error.to_string())
}
