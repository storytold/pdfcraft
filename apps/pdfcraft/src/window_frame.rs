//! Keeps the custom (integrated) title bar's undecorated window truly borderless on Windows
//! (#8845, #8793, #9040).
//!
//! winit 0.30 gives an undecorated window the `WS_CAPTION | WS_BORDER` styles and hides the
//! non-client area by spreading the client rect over it (`WM_NCCALCSIZE`). On some systems the
//! desktop compositor still reserves that frame for the window surface: the content is drawn
//! offset by the caption and border, leaving a black bar at the top, while the pointer keeps the
//! un-offset client coordinates, so a click lands above the control that is drawn under it.
//!
//! PhotoCraft (storytold/photocraft#2401, #2246), VectorCraft, FigCraft and DesignCraft fixed the
//! same symptom the same way: strip `WS_CAPTION`/`WS_BORDER` and have Windows recalculate the
//! frame. winit puts the styles back whenever it changes the window flags (maximize, restore,
//! ...), so the guard runs every frame; once they are gone it only reads the style.
//!
//! The Windows calls go through safe `winsafe` wrappers; the workspace forbids `unsafe`, and
//! winsafe cannot wrap a raw handle without it, so the window is found among the UI thread's
//! windows by its handle, as `window_placement` does.

use std::sync::Weak;

use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winsafe::{HWND, HwndPlace, POINT, SIZE, co};

/// A guard that keeps `window` borderless; call it once per frame on the UI thread. `None` when
/// the window's handle is not a Win32 one.
pub(super) fn guard(window: &std::sync::Arc<winit::window::Window>) -> Option<Box<dyn FnMut()>> {
    let RawWindowHandle::Win32(raw) = window.window_handle().ok()?.as_raw() else { return None };
    let target = raw.hwnd.get();
    let root: Weak<winit::window::Window> = std::sync::Arc::downgrade(window);
    let guard = move || {
        // The window is gone once the app is closing.
        if root.upgrade().is_none() {
            return;
        }
        strip_window(target);
    };
    guard();
    Some(Box::new(guard))
}

/// An immediate viewport does not refresh its minimized flag until its parent
/// draws it. The active window belongs to this UI thread, unlike the global
/// foreground window, which could be in an unrelated application.
pub(super) fn restored_document(title: &str) -> bool {
    HWND::GetActiveWindow().is_some_and(|window| {
        window.IsWindowVisible() && !window.IsIconic() && !title.is_empty() && window.GetWindowText().is_ok_and(|text| text == title)
    })
}

/// Immediate viewports do not hand the app a winit Window. Match the title and
/// client origin on this UI thread, including windows already routed by Craft.
pub(super) fn guard_document(ctx: &egui::Context, title: &str) {
    use craft::ui::runtime::windows::WindowHost;

    let host = WindowHost::of(ctx);
    if ctx.viewport_id() == egui::ViewportId::ROOT || !matches!(host.frame(), craft::window::policy::Frame::Integrated(_)) {
        return;
    }
    let Some(facts) = host.facts(ctx.viewport_id()) else { return };
    let Some(scale) = facts.scale else { return };
    let scale = scale * ctx.zoom_factor();
    let origin = [(facts.inner.min.x * scale).round() as i32, (facts.inner.min.y * scale).round() as i32];
    if title.is_empty() {
        return;
    }
    let mut matched = None;
    let _ = winsafe::EnumThreadWindows(winsafe::GetCurrentThreadId(), |window| {
        if window.GetWindowText().is_ok_and(|text| text == title)
            && window.ClientToScreen(POINT::new()).is_ok_and(|point| point.x.abs_diff(origin[0]) <= 2 && point.y.abs_diff(origin[1]) <= 2)
        {
            if matched.take().is_some() {
                return false;
            }
            matched = Some(window);
        }
        true
    });
    if let Some(window) = matched {
        strip(&window);
    }
}

fn strip_window(target: isize) {
    let _ = winsafe::EnumThreadWindows(winsafe::GetCurrentThreadId(), |hwnd| {
        if hwnd.ptr() as isize == target {
            strip(&hwnd);
            return false;
        }
        true
    });
}

/// Removes `WS_CAPTION`/`WS_BORDER` and has Windows recalculate the frame. A no-op once they are
/// gone, so it is cheap to call every frame.
fn strip(hwnd: &HWND) {
    let style = hwnd.style();
    let without = borderless(style);
    if without.raw() == style.raw() {
        return;
    }
    hwnd.set_style(without);
    let _ = hwnd.SetWindowPos(
        HwndPlace::None,
        POINT::new(),
        SIZE::new(),
        co::SWP::FRAMECHANGED | co::SWP::NOMOVE | co::SWP::NOSIZE | co::SWP::NOZORDER | co::SWP::NOACTIVATE,
    );
}

/// `style` without the OS title bar and frame (`WS_CAPTION`, which already includes `WS_BORDER`).
/// The sizing border (`WS_THICKFRAME`) stays, so edge resizing and Aero snap keep working.
fn borderless(style: co::WS) -> co::WS {
    style & !(co::WS::CAPTION | co::WS::BORDER)
}

#[cfg(test)]
mod tests {
    use super::borderless;
    use winsafe::co;

    #[test]
    fn the_borderless_style_drops_the_caption_and_border_only() {
        // `WS_CAPTION` is 0x00c0_0000 and already contains `WS_BORDER` (0x0080_0000).
        let decorated = co::WS::CAPTION | co::WS::BORDER | co::WS::SYSMENU | co::WS::THICKFRAME | co::WS::MAXIMIZEBOX | co::WS::MINIMIZEBOX;
        let bare = borderless(decorated);
        assert!(!bare.has(co::WS::CAPTION), "caption gone");
        assert!(!bare.has(co::WS::BORDER), "border gone");
        assert!(bare.has(co::WS::THICKFRAME), "edge resizing kept");
        assert!(bare.has(co::WS::MAXIMIZEBOX) && bare.has(co::WS::SYSMENU), "window buttons kept");
        // Already borderless: unchanged, so the per-frame call does nothing.
        assert_eq!(bare.raw(), borderless(bare).raw());
    }
}
