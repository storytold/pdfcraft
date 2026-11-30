//! Older Windows OpenGL drivers can paint a borderless client one caption height below
//! its real input coordinates (#8845, emilk/egui#2770). A native non-client frame keeps
//! rendering and hit testing in the same coordinate system.
#[cfg(target_os = "windows")]
pub(crate) fn windows_build() -> Option<u32> {
    use winsafe::{HKEY, RegistryValue, co::RRF};

    let RegistryValue::Sz(build) =
        HKEY::LOCAL_MACHINE.RegGetValue(Some(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), Some("CurrentBuildNumber"), RRF::RT_REG_SZ).ok()?
    else {
        return None;
    };
    build.parse().ok()
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn windows_build() -> Option<u32> {
    None
}

pub(crate) fn requires_native_frame(build: Option<u32>, renderer: eframe::Renderer) -> bool {
    renderer == eframe::Renderer::Glow && build.is_some_and(|build| (10240..22000).contains(&build))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::Renderer::{Glow, Wgpu};

    #[test]
    fn windows_10_glow_uses_native_decorations() {
        for build in [10240, 19045] {
            assert!(requires_native_frame(Some(build), Glow));
            assert!(!requires_native_frame(Some(build), Wgpu));
        }
        for build in [None, Some(9600), Some(22000), Some(26100)] {
            assert!(!requires_native_frame(build, Glow));
        }
    }
}
