//! Supply the real Windows desktop coordinates and work areas for menus and modal dialogs.

use craft::behavior::{Monitor, MonitorKey};
use craft::window::system::{SystemWindows, WindowSystem};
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

    fn primary_held(&self) -> Option<bool> {
        SystemWindows.primary_held()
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
                let point = POINT { x: pos.x, y: pos.y };
                let Ok(info) = HMONITOR::MonitorFromPoint(point, co::MONITOR::DEFAULTTONULL).GetMonitorInfo() else { return monitor };
                let work = info.rcWork;
                let (Ok(w), Ok(h)) = (u32::try_from(work.right - work.left), u32::try_from(work.bottom - work.top)) else { return monitor };
                monitor.with_work_px([work.left, work.top], [w, h])
            })
            .collect();
        *cached = Some((Instant::now(), displays.clone()));
        displays
    }
}
