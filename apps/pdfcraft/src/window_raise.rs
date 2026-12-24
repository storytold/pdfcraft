//! Brings the window forward when another launch hands it files (#10340).
//!
//! winit's `Window::focus_window`, which egui's `ViewportCommand::Focus` calls, gets round
//! Windows' foreground lock by sending a Left Alt press and release to the whole system
//! (`force_window_active`), so any other program with a shortcut on Left Alt fired whenever a file
//! opened in the running PdfCraft. The launch that hands the files over is allowed to set the
//! foreground and passes that on (`single_instance::hand_off`), so the window comes forward with a
//! plain `SetForegroundWindow`. Where Windows still refuses, its taskbar button flashes instead.
//!
//! The Windows calls go through safe `winsafe` wrappers; the workspace forbids `unsafe`, and
//! winsafe cannot wrap a raw handle without it, so the window is found among the UI thread's
//! windows by its handle, as `window_placement` does.

use std::sync::{Arc, Weak};

use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winsafe::{FLASHWINFO, co};

/// What brings `window` forward; call it on the UI thread. It says whether it found the window.
/// `None` when the window's handle is not a Win32 one.
pub(super) fn raiser(window: &Arc<winit::window::Window>) -> Option<Box<dyn FnMut() -> bool>> {
    let RawWindowHandle::Win32(raw) = window.window_handle().ok()?.as_raw() else { return None };
    let target = raw.hwnd.get();
    let root: Weak<winit::window::Window> = Arc::downgrade(window);
    // The window is gone once the app is closing.
    Some(Box::new(move || root.upgrade().is_some() && raise(target)))
}

/// Restores the UI thread's window `target` and makes it the foreground window, or flashes its
/// taskbar button until it is activated when Windows doesn't let it come forward. Whether the
/// window was found.
pub(super) fn raise(target: isize) -> bool {
    let mut found = false;
    let _ = winsafe::EnumThreadWindows(winsafe::GetCurrentThreadId(), |hwnd| {
        if hwnd.ptr() as isize == target {
            found = true;
            if hwnd.IsIconic() {
                let _ = hwnd.ShowWindow(co::SW::RESTORE);
            }
            if !hwnd.SetForegroundWindow() {
                let mut flash = FLASHWINFO::default();
                flash.hwnd = hwnd;
                flash.dwFlags = co::FLASHW::ALL | co::FLASHW::TIMERNOFG;
                let _ = winsafe::FlashWindowEx(&flash);
            }
        }
        true
    });
    found
}
