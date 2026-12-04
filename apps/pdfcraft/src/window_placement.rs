//! Keep the restored Windows window on its monitor after a first launch or DPI change.

use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winsafe::{HMONITOR, HWND, POINT, RECT, WINDOWPLACEMENT, co};

// Win32 keeps the normal outer rectangle in workspace coordinates even while the HWND is iconic.
// Store it without translating it through the minimized window's client size, location or DPI.
const RESTORE_KEY: &str = "pdfcraft.win32.minimized_restore";
type NormalPlacement = ([i32; 4], bool);

pub(super) fn save(window: &winit::window::Window, storage: &mut dyn eframe::Storage) {
    with_hwnd(window, |hwnd| {
        if hwnd.IsIconic() {
            // eframe just wrote the iconic window into this slot. A normal first-run window is
            // preferable even if Windows cannot supply its placement during shutdown.
            storage.remove_string("window");
            let mut p = WINDOWPLACEMENT::default();
            hwnd.GetWindowPlacement(&mut p)?;
            let r = p.rcNormalPosition;
            if r.right > r.left && r.bottom > r.top {
                let normal: NormalPlacement = ([r.left, r.top, r.right, r.bottom], p.flags.has(co::WPF::RESTORETOMAXIMIZED));
                eframe::set_value(storage, RESTORE_KEY, &normal);
            }
        } else {
            // eframe's ordinary placement supersedes any previous minimized save.
            storage.remove_string(RESTORE_KEY);
        }
        Ok(())
    });
}

pub(super) fn restore(window: &winit::window::Window, storage: Option<&dyn eframe::Storage>, zoom: f32) {
    // Presentation belongs to the document session. An OS fullscreen flag restored
    // by eframe while PdfCraft is showing Home otherwise leaves Home without captions.
    if window.fullscreen().is_some() {
        window.set_fullscreen(None);
    }
    let previous = storage.and_then(|s| eframe::get_value::<NormalPlacement>(s, RESTORE_KEY));
    with_hwnd(window, |hwnd| {
        if let Some(([left, top, right, bottom], maximized)) = previous
            && right > left
            && bottom > top
        {
            let mut p = WINDOWPLACEMENT::default();
            hwnd.GetWindowPlacement(&mut p)?;
            p.rcNormalPosition = RECT { left, top, right, bottom };
            p.showCmd = if maximized { co::SW::SHOWMAXIMIZED } else { co::SW::SHOWNORMAL };
            hwnd.SetWindowPlacement(&p)?;
        } else if storage.is_some_and(|s| s.get_string("window").is_some()) && !hwnd.IsIconic() {
            // Releases before this guard can reopen at egui's 64-point floor. At 100% Windows
            // also imposes a 160px minimum width, so testing for 64 in both axes misses it.
            let scale = window.scale_factor() * f64::from(zoom);
            let inner = window.inner_size().to_logical::<f64>(scale);
            if is_minimized_floor(inner.width, inner.height) {
                let monitor = hwnd.MonitorFromWindow(co::MONITOR::DEFAULTTONEAREST).GetMonitorInfo()?;
                let work = monitor.rcWork;
                let width = (1440.0 * scale).min(0.9 * f64::from(work.right - work.left)).round() as u32;
                let height = (920.0 * scale).min(0.9 * f64::from(work.bottom - work.top)).round() as u32;
                let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(width, height));
            }
        }
        fit_restore_bounds(hwnd)
    });
}

fn is_minimized_floor(width: f64, height: f64) -> bool {
    width < f64::from(pdfcraft_ui_egui::MIN_WINDOW_SIZE[0]) && height <= 64.5
}

fn with_hwnd(window: &winit::window::Window, mut action: impl FnMut(&HWND) -> winsafe::SysResult<()>) {
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else { return };
    // Borrow the matching handle from the window thread using winsafe's safe API.
    if let Err(error) = winsafe::EnumThreadWindows(winsafe::GetCurrentThreadId(), |hwnd| {
        if hwnd.ptr() as isize == raw.hwnd.get()
            && let Err(error) = action(&hwnd)
        {
            log::warn!("could not apply the PdfCraft window placement: {error}");
        }
        true
    }) {
        log::warn!("could not read the PdfCraft window placement: {error}");
    }
}

fn fit_restore_bounds(hwnd: &HWND) -> winsafe::SysResult<()> {
    let mut placement = WINDOWPLACEMENT::default();
    hwnd.GetWindowPlacement(&mut placement)?;
    let monitor = hwnd.MonitorFromWindow(co::MONITOR::DEFAULTTONEAREST).GetMonitorInfo()?;
    // WINDOWPLACEMENT for the main window is in workspace coordinates. Monitor work
    // areas are in screen coordinates, including the taskbar's left/top displacement.
    let dx = monitor.rcWork.left - monitor.rcMonitor.left;
    let dy = monitor.rcWork.top - monitor.rcMonitor.top;
    let r = placement.rcNormalPosition;
    let screen = RECT { left: r.left + dx, right: r.right + dx, top: r.top + dy, bottom: r.bottom + dy };
    if let Some(bounds) = fitted(screen, monitor.rcWork) {
        // On vertically staggered monitors, opposite corners can be visible while
        // the top-right caption controls are in the gap between screens.
        let corners = [
            POINT { x: screen.left, y: screen.top },
            POINT { x: screen.right - 1, y: screen.top },
            POINT { x: screen.left, y: screen.bottom - 1 },
            POINT { x: screen.right - 1, y: screen.bottom - 1 },
        ];
        if corners.iter().all(|p| {
            HMONITOR::MonitorFromPoint(*p, co::MONITOR::DEFAULTTONULL)
                .GetMonitorInfo()
                .is_ok_and(|m| p.x >= m.rcWork.left && p.x < m.rcWork.right && p.y >= m.rcWork.top && p.y < m.rcWork.bottom)
        }) {
            return Ok(());
        }
        placement.rcNormalPosition = RECT { left: bounds.left - dx, right: bounds.right - dx, top: bounds.top - dy, bottom: bounds.bottom - dy };
        // Keep showCmd: maximized windows stay maximized, but Restore gets usable bounds.
        hwnd.SetWindowPlacement(&placement)?;
    }
    Ok(())
}

fn fitted(rect: RECT, work: RECT) -> Option<RECT> {
    let width = rect.right.saturating_sub(rect.left);
    let height = rect.bottom.saturating_sub(rect.top);
    let room_x = work.right.saturating_sub(work.left);
    let room_y = work.bottom.saturating_sub(work.top);
    if width <= 0 || height <= 0 || room_x <= 0 || room_y <= 0 {
        return None;
    }
    if rect.left >= work.left && rect.top >= work.top && rect.right <= work.right && rect.bottom <= work.bottom {
        return None;
    }
    // A screen-sized default plus Windows' cascaded origin is the common first-run case.
    // Leave room around the restored window so Maximize and Restore are visibly distinct.
    let (width, height) =
        if width >= room_x && height >= room_y { (room_x - room_x / 10, room_y - room_y / 10) } else { (width.min(room_x), height.min(room_y)) };
    let left = rect.left.clamp(work.left, work.right - width);
    let top = rect.top.clamp(work.top, work.bottom - height);
    Some(RECT { left, top, right: left + width, bottom: top + height })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_minimized_floor_after_windows_clamps_the_saved_size() {
        assert!(is_minimized_floor(160.0, 64.0));
        assert!(is_minimized_floor(64.0, 64.0));
        assert!(!is_minimized_floor(860.0, 570.0));
        assert!(!is_minimized_floor(160.0, 520.0));
    }

    #[test]
    fn restore_after_high_dpi_startup_keeps_the_caption_controls_on_screen() {
        let work = RECT { left: 0, top: 0, right: 3456, bottom: 2040 };
        let old = RECT { left: 305, top: 305, right: 3761, bottom: 2465 };
        let expected = RECT { left: 305, top: 204, right: 3416, bottom: 2040 };
        assert!(fitted(old, work) == Some(expected));
        assert!(fitted(work, work).is_none());
    }

    #[test]
    fn a_saved_window_keeps_its_size_and_monitor_when_only_its_origin_is_wrong() {
        let work = RECT { left: -1920, top: 40, right: 0, bottom: 1080 };
        let old = RECT { left: -620, top: 200, right: 580, bottom: 900 };
        let expected = RECT { left: -1200, top: 200, right: 0, bottom: 900 };
        assert!(fitted(old, work) == Some(expected));
        assert!(fitted(expected, work).is_none());
    }
}
