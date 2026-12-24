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

struct RestoreScope(Option<Guard>);

impl Drop for RestoreScope {
    fn drop(&mut self) {
        CURRENT.with(|current| *current.borrow_mut() = self.0.take());
    }
}

/// Runs `f` with `guard` in force on this thread (none: as before), then puts back what was.
pub fn confine<R>(guard: Option<&Guard>, f: impl FnOnce() -> R) -> R {
    let _restore = RestoreScope(CURRENT.with(|current| current.replace(guard.cloned())));
    f()
}

/// Capture the folders for work that will run after this UI pass.
pub(crate) fn current() -> Option<Guard> {
    CURRENT.with(|current| current.borrow().clone())
}

/// Whether an agent's folders are in force on this thread.
pub fn confined() -> bool {
    CURRENT.with(|current| current.borrow().is_some())
}

/// `Err` when the folders in force refuse `use_` of `path`; `Ok` with none in force.
pub fn check(path: &Path, use_: FileUse) -> Result<(), String> {
    let guard = current();
    match guard {
        Some(guard) => guard(path, use_),
        None => Ok(()),
    }
}
