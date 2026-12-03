//! Supply the real desktop coordinates for menus, modal dialogs and floating windows, with the work areas on Windows.
//! Without the monitors, the framework guesses where the window's monitor is from its size alone, which places it
//! wrongly beside a monitor of another size.

use craft::behavior::{Monitor, MonitorKey};
use craft::window::system::{HeldButtons, SystemWindows, WindowSystem};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use winit::window::Window;
#[cfg(target_os = "windows")]
use winsafe::{HMONITOR, POINT, co};

pub(super) struct DesktopWindows {
    window: Weak<Window>,
    monitors: Mutex<Option<(Instant, Vec<Monitor>)>>,
}

impl DesktopWindows {
    pub(super) fn new(window: Option<&Arc<Window>>) -> Self {
        Self { window: window.map(Arc::downgrade).unwrap_or_default(), monitors: Mutex::default() }
    }
}

impl WindowSystem for DesktopWindows {
    fn desktop_pointer(&self) -> Option<[f32; 2]> {
        SystemWindows.desktop_pointer()
    }

    fn buttons_held(&self) -> Option<HeldButtons> {
        SystemWindows.buttons_held()
    }

    fn discard_marked_text(&self) -> bool {
        SystemWindows.discard_marked_text()
    }

    fn command_held(&self) -> Option<bool> {
        SystemWindows.command_held()
    }

    fn warp_pointer(&self, point: [f32; 2]) -> bool {
        SystemWindows.warp_pointer(point)
    }

    fn monitors(&self) -> Vec<Monitor> {
        let mut cached = self.monitors.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((when, displays)) = cached.as_ref()
            && when.elapsed() < Duration::from_secs(1)
        {
            return displays.clone();
        }
        let Some(window) = self.window.upgrade() else { return Vec::new() };
        let displays: Vec<_> = window
            .available_monitors()
            .map(|handle| {
                let size = handle.size();
                let size = [size.width, size.height];
                let pos = handle.position();
                let monitor =
                    Monitor::new(MonitorKey::new(handle.name().unwrap_or_default(), size), [pos.x, pos.y], size, handle.scale_factor() as f32);
                with_work_area(monitor, [pos.x, pos.y])
            })
            .collect();
        *cached = Some((Instant::now(), displays.clone()));
        displays
    }
}

/// `monitor` with the part the taskbar leaves free, as Windows tells it for the monitor at `pos`.
#[cfg(target_os = "windows")]
fn with_work_area(monitor: Monitor, pos: [i32; 2]) -> Monitor {
    let point = POINT { x: pos[0], y: pos[1] };
    let Ok(info) = HMONITOR::MonitorFromPoint(point, co::MONITOR::DEFAULTTONULL).GetMonitorInfo() else { return monitor };
    let work = info.rcWork;
    let (Ok(w), Ok(h)) = (u32::try_from(work.right - work.left), u32::try_from(work.bottom - work.top)) else { return monitor };
    monitor.with_work_px([work.left, work.top], [w, h])
}

/// `monitor` as winit lists it: elsewhere the work area is not read, and the framework keeps room for a Dock or panel.
#[cfg(not(target_os = "windows"))]
fn with_work_area(monitor: Monitor, _pos: [i32; 2]) -> Monitor {
    monitor
}
