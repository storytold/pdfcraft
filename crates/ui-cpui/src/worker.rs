//! Where long work runs: a thread of its own, or — where the build has no threads — the frame
//! that asked for it. Either way the window is woken, so the next frame collects the result.

use cpui::Waker;

/// Runs `work` off the frame thread, then wakes the window.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run(waker: Waker, work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        work();
        waker.wake();
    });
}

/// The web build has no worker threads: the work runs on the frame that asked for it, and the
/// frame after it collects the result.
#[cfg(target_arch = "wasm32")]
pub(crate) fn run(_waker: Waker, work: impl FnOnce() + 'static) {
    work();
}
