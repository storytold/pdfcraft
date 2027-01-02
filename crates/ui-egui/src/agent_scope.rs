//! The agent folders in force on the UI thread: while the window answers a request from an agent
//! in the open window, and while the input that request queued is handled, every file the window
//! opens or saves for it must lie in the agent folders ([`crate::agents`]). The person's own work
//! runs with nothing in force.
//!
//! The window checks a path where it opens a file ([`crate::PdfCraftApp::open_path`] and the
//! others that open through it) and in its file service ([`crate::confined_files::ConfinedFiles`]:
//! saves, reads, and the file picks a request answers).

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

/// Opening a file, or saving one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileUse {
    Read,
    Write,
}

/// Whether the agent folders allow `FileUse` of a path; `Err` says why not, in words for the agent.
pub type Guard = Arc<dyn Fn(&Path, FileUse) -> Result<(), String> + Send + Sync>;

/// A guard that allows nothing: agents have no folder to use.
pub fn deny_all() -> Guard {
    Arc::new(|path, _| Err(format!("agents have no folder to open or save files in, so {} can't be used", path.display())))
}

thread_local! {
    static CURRENT: RefCell<Option<Guard>> = const { RefCell::new(None) };
}

/// Runs `f` with `guard` in force on this thread (none: as before), then puts back what was.
pub fn confine<R>(guard: Option<&Guard>, f: impl FnOnce() -> R) -> R {
    let before = CURRENT.with(|current| current.replace(guard.cloned()));
    let result = f();
    CURRENT.with(|current| *current.borrow_mut() = before);
    result
}

/// The guard in force on this thread, for work that finishes later under the same guard (a folder
/// scan an agent's request started).
pub fn current() -> Option<Guard> {
    CURRENT.with(|current| current.borrow().clone())
}

/// Whether an agent's folders are in force on this thread.
pub fn confined() -> bool {
    CURRENT.with(|current| current.borrow().is_some())
}

/// `Err` when the folders in force refuse `use_` of `path`; `Ok` with none in force.
pub fn check(path: &Path, use_: FileUse) -> Result<(), String> {
    let guard = CURRENT.with(|current| current.borrow().clone());
    match guard {
        Some(guard) => guard(path, use_),
        None => Ok(()),
    }
}
