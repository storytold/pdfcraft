//! Supply the real Windows desktop coordinates and work areas for menus and modal dialogs.

use craft::behavior::{Monitor, MonitorKey};
use craft::window::system::{DesktopPointer, HeldButtons, SystemWindows, WindowSystem};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use winit::window::Window;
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

    fn desktop_pointer_sample(&self) -> Option<DesktopPointer> {
        SystemWindows.desktop_pointer_sample()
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

    fn key_held(&self, name: &str) -> Option<bool> {
        SystemWindows.key_held(name)
    }

    fn app_active(&self) -> Option<bool> {
        SystemWindows.app_active()
    }

    fn window_maximized(&self, title: &str) -> Option<bool> {
        SystemWindows.window_maximized(title)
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
            .filter_map(|handle| {
                let pos = handle.position();
                // winit's `size` and `name` unwrap the same query, which panics if the display has gone since
                // enumeration. The fallible query supplies the bounds and the name instead; a display it cannot
                // answer is skipped.
                let point = POINT { x: pos.x, y: pos.y };
                let info = HMONITOR::MonitorFromPoint(point, co::MONITOR::DEFAULTTONULL).GetMonitorInfo().ok()?;
                let bounds = info.rcMonitor;
                let size = [u32::try_from(bounds.right - bounds.left).ok()?, u32::try_from(bounds.bottom - bounds.top).ok()?];
                let monitor = Monitor::new(MonitorKey::new(info.szDevice(), size), [pos.x, pos.y], size, handle.scale_factor() as f32);
                let work = info.rcWork;
                let (Ok(w), Ok(h)) = (u32::try_from(work.right - work.left), u32::try_from(work.bottom - work.top)) else { return Some(monitor) };
                Some(monitor.with_work_px([work.left, work.top], [w, h]))
            })
            .collect();
        *cached = Some((Instant::now(), displays.clone()));
        displays
    }
}
