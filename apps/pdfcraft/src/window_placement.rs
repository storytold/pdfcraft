//! Keep the restored Windows window on its monitor after a first launch or DPI change.

use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winsafe::{HMONITOR, HWND, POINT, RECT, WINDOWPLACEMENT, co};

// Win32 keeps the normal outer rectangle in workspace coordinates even while the window is
// minimized or maximized. Keep the existing storage key so old profiles still restore.
const RESTORE_KEY: &str = "pdfcraft.win32.minimized_restore";
type NormalPlacement = ([i32; 4], bool);

pub(super) fn save(window: &winit::window::Window, storage: &mut dyn eframe::Storage) {
    with_hwnd(window, |hwnd| {
        let iconic = hwnd.IsIconic();
        if iconic {
            // eframe just wrote the iconic window into this slot. A normal first-run window is
            // preferable even if Windows cannot supply its placement during shutdown.
            storage.remove_string("window");
        }
        let zoomed = hwnd.IsZoomed();
        if iconic || zoomed {
            // eframe can hold older normal geometry after we restore native placement.
            let mut placement = WINDOWPLACEMENT::default();
            hwnd.GetWindowPlacement(&mut placement)?;
            if let Some(normal) = normal_snapshot(&placement, iconic, zoomed) {
                eframe::set_value(storage, RESTORE_KEY, &normal);
            }
        } else {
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
        let visible = hwnd.IsWindowVisible();
        let restore_maximized = should_restore_maximized(visible, window.is_maximized(), previous);
        let result = (|| -> winsafe::SysResult<()> {
            if let Some(([left, top, right, bottom], maximized)) = previous
                && right > left
                && bottom > top
            {
                let mut p = WINDOWPLACEMENT::default();
                hwnd.GetWindowPlacement(&mut p)?;
                p.rcNormalPosition = RECT { left, top, right, bottom };
                let desired = if maximized { co::SW::SHOWMAXIMIZED } else { co::SW::SHOWNORMAL };
                p.showCmd = placement_show_cmd(visible, desired);
                hwnd.SetWindowPlacement(&p)?;
            } else if storage.is_some_and(|s| s.get_string("window").is_some()) && !hwnd.IsIconic() && !hwnd.IsZoomed() {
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
            if (hwnd.IsZoomed() || restore_maximized) && (previous.is_some() || storage.is_some_and(|s| s.get_string("window").is_some())) {
                repair_maximized_floor(hwnd, window.scale_factor() * f64::from(zoom))?;
            }
            fit_restore_bounds(hwnd)
        })();
        if restore_maximized {
            // Apply deferred maximization after every hidden `SetWindowPlacement(SW_HIDE)` call
            // (including error paths): resizing a hidden non-maximized HWND dispatches
            // `WM_SIZE(SIZE_RESTORED)`, which clears winit's cached `MAXIMIZED` flag. winit defers
            // `SW_MAXIMIZE` until eframe calls `set_visible(true)` after frame 1 paints.
            window.set_maximized(true);
        }
        result
    });
}

fn normal_snapshot(placement: &WINDOWPLACEMENT, iconic: bool, zoomed: bool) -> Option<NormalPlacement> {
    let r = placement.rcNormalPosition;
    (r.right > r.left && r.bottom > r.top).then(|| {
        // Hiding a maximized window before GPU teardown sets `showCmd` to `SW_HIDE`, while
        // `WS_MAXIMIZE` (`IsZoomed`) still reflects the maximized state (#11065).
        let maximized = if iconic { placement.flags.has(co::WPF::RESTORETOMAXIMIZED) } else { zoomed || placement.showCmd == co::SW::SHOWMAXIMIZED };
        ([r.left, r.top, r.right, r.bottom], maximized)
    })
}

fn repair_maximized_floor(hwnd: &HWND, scale: f64) -> winsafe::SysResult<()> {
    let mut placement = WINDOWPLACEMENT::default();
    hwnd.GetWindowPlacement(&mut placement)?;
    let dpi = hwnd.GetDpiForWindow();
    if dpi == 0 {
        return Ok(());
    }

    // Subtract the normal window's non-client area, not the current maximized frame.
    let style = hwnd.style() & !co::WS::MAXIMIZE;
    let frame = winsafe::AdjustWindowRectExForDpi(RECT::default(), style, hwnd.GetMenu().is_some(), hwnd.style_ex(), dpi)?;
    let work = hwnd.MonitorFromWindow(co::MONITOR::DEFAULTTONEAREST).GetMonitorInfo()?.rcWork;
    if let Some(normal) = repaired_normal_floor(placement.rcNormalPosition, frame, work, scale) {
        placement.rcNormalPosition = normal;
        // Preserve the native show state when visible; keep a hidden startup window hidden.
        placement.showCmd = placement_show_cmd(hwnd.IsWindowVisible(), placement.showCmd);
        hwnd.SetWindowPlacement(&placement)?;
    }
    Ok(())
}

fn repaired_normal_floor(normal: RECT, frame: RECT, work: RECT, scale: f64) -> Option<RECT> {
    let frame_width = frame.right.saturating_sub(frame.left);
    let frame_height = frame.bottom.saturating_sub(frame.top);
    let client_width = normal.right.saturating_sub(normal.left).saturating_sub(frame_width);
    let client_height = normal.bottom.saturating_sub(normal.top).saturating_sub(frame_height);
    if client_width <= 0 || client_height <= 0 || !is_minimized_floor(f64::from(client_width) / scale, f64::from(client_height) / scale) {
        return None;
    }
    let width = (1440.0 * scale + f64::from(frame_width)).min(0.9 * f64::from(work.right.saturating_sub(work.left))).round() as i32;
    let height = (920.0 * scale + f64::from(frame_height)).min(0.9 * f64::from(work.bottom.saturating_sub(work.top))).round() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(RECT { right: normal.left.saturating_add(width), bottom: normal.top.saturating_add(height), ..normal })
}

fn is_minimized_floor(width: f64, height: f64) -> bool {
    width < f64::from(pdfcraft_ui_egui::MIN_WINDOW_SIZE[0]) && height <= 64.5
}

fn with_hwnd(window: &winit::window::Window, mut action: impl FnMut(&HWND) -> winsafe::SysResult<()>) {
    let handle = match window.window_handle() {
        Ok(handle) => handle,
        Err(error) => {
            log::warn!("could not get the PdfCraft window handle: {error}");
            return;
        }
    };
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
        // Keep showCmd when visible, and keep a hidden startup window hidden until eframe's first paint.
        placement.showCmd = placement_show_cmd(hwnd.IsWindowVisible(), placement.showCmd);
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

/// Keeps a hidden startup window hidden when applying placement before eframe's first paint.
/// `GetWindowPlacement` returns `SW_SHOWNORMAL`/`SW_SHOWMAXIMIZED` even without `WS_VISIBLE`,
/// and passing those values to `SetWindowPlacement` immediately shows the unpainted white HWND.
/// Passing `SW_HIDE` moves/resizes `rcNormalPosition` while keeping the window hidden until
/// eframe shows it after frame 1 paints.
fn placement_show_cmd(visible: bool, desired: co::SW) -> co::SW {
    if visible { desired } else { co::SW::HIDE }
}

/// Whether a hidden startup window should have deferred maximization reapplied after all
/// `SetWindowPlacement(SW_HIDE)` calls finish. A valid `previous` snapshot owns the maximized
/// choice; otherwise preserve whatever `eframe` already requested before `restore` ran.
fn should_restore_maximized(visible: bool, was_maximized: bool, previous: Option<NormalPlacement>) -> bool {
    if visible {
        return false;
    }
    match previous {
        Some(([left, top, right, bottom], maximized)) if right > left && bottom > top => maximized,
        _ => was_maximized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximized_save_keeps_native_normal_geometry_after_relaunch() {
        let mut p = WINDOWPLACEMENT::default();
        p.showCmd = co::SW::SHOWMAXIMIZED;
        p.rcNormalPosition = RECT { left: 80, top: 90, right: 880, bottom: 690 };
        assert_eq!(normal_snapshot(&p, false, true), Some(([80, 90, 880, 690], true)));
        // Hiding a maximized window before teardown sets `showCmd` to `SW_HIDE`, while `IsZoomed` stays true.
        p.showCmd = co::SW::HIDE;
        assert_eq!(normal_snapshot(&p, false, true), Some(([80, 90, 880, 690], true)));
    }

    #[test]
    fn maximized_restore_repairs_the_hidden_floor_sized_rectangle_at_high_dpi() {
        let frame = RECT { left: -12, top: -45, right: 12, bottom: 12 };
        let work = RECT { left: 0, top: 0, right: 1600, bottom: 1000 };
        let small = RECT { left: 20, top: 30, right: 284, bottom: 183 };
        let healthy = RECT { left: 20, top: 30, right: 1100, bottom: 740 };
        assert_eq!(
            repaired_normal_floor(small, frame, work, 1.5).map(|rect| [rect.left, rect.top, rect.right, rect.bottom]),
            Some([20, 30, 1460, 930])
        );
        assert!(repaired_normal_floor(healthy, frame, work, 1.5).is_none());
    }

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

    #[test]
    fn hidden_startup_placement_keeps_window_hidden_until_first_paint() {
        assert_eq!(placement_show_cmd(false, co::SW::SHOWNORMAL), co::SW::HIDE);
        assert_eq!(placement_show_cmd(false, co::SW::SHOWMAXIMIZED), co::SW::HIDE);
        assert_eq!(placement_show_cmd(true, co::SW::SHOWNORMAL), co::SW::SHOWNORMAL);
        assert_eq!(placement_show_cmd(true, co::SW::SHOWMAXIMIZED), co::SW::SHOWMAXIMIZED);
    }

    #[test]
    fn deferred_maximization_survives_hidden_placement_updates() {
        let valid = ([80, 90, 880, 690], true);
        let valid_normal = ([80, 90, 880, 690], false);
        let invalid = ([880, 90, 80, 690], true);
        assert!(should_restore_maximized(false, false, Some(valid)));
        assert!(!should_restore_maximized(false, true, Some(valid_normal)));
        assert!(should_restore_maximized(false, true, None));
        assert!(should_restore_maximized(false, true, Some(invalid)));
        assert!(!should_restore_maximized(false, false, None));
        assert!(!should_restore_maximized(true, true, Some(valid)));
    }
}
