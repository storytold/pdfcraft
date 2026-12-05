#[cfg(target_os = "macos")]
pub(super) mod macos_association;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod open_worker;
#[cfg(target_os = "macos")]
pub(super) mod panel_menu;
pub mod ui_scale;
pub mod updates;

/// Wall time for comparing PDF and filesystem timestamps on desktop and in the browser.
pub(super) fn wall_time() -> std::time::SystemTime {
    #[cfg(not(target_arch = "wasm32"))]
    return std::time::SystemTime::now();

    #[cfg(target_arch = "wasm32")]
    {
        // File metadata uses std's timestamp type. Only the clock read needs the browser.
        let since_epoch = web_time::UNIX_EPOCH.elapsed().unwrap_or_default();
        std::time::UNIX_EPOCH + since_epoch
    }
}
