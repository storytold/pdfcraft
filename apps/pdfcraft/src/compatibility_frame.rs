//! Older Windows OpenGL drivers can paint a borderless client one caption height below
//! its real input coordinates (#8845, emilk/egui#2770). A native non-client frame keeps
//! rendering and hit testing in the same coordinate system.
#[cfg(target_os = "windows")]
fn registry_build() -> Option<String> {
    use winsafe::{HKEY, RegistryValue, co::RRF};

    let RegistryValue::Sz(build) =
        HKEY::LOCAL_MACHINE.RegGetValue(Some(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), Some("CurrentBuildNumber"), RRF::RT_REG_SZ).ok()?
    else {
        return None;
    };
    Some(build)
}

#[cfg(not(target_os = "windows"))]
fn registry_build() -> Option<String> {
    None
}

/// The Windows build number, or `None` on other systems or when the registry doesn't give one.
pub(crate) fn windows_build() -> Option<u32> {
    registry_build().as_deref().and_then(parse_build)
}

/// The build number as the registry stores it: a decimal string, possibly padded with whitespace or NULs.
fn parse_build(value: &str) -> Option<u32> {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\0').parse().ok()
}

/// Whether `renderer` needs the native frame on Windows `build`: OpenGL does on Windows 10 (#8845)
/// and Windows 11 (#9841, #9040, #9548).
pub(crate) fn requires_native_frame(build: Option<u32>, renderer: eframe::Renderer) -> bool {
    renderer == eframe::Renderer::Glow && build.is_some_and(|build| build >= 10240)
}

/// Who draws the root window's frame for `renderer`, and whether the driver forces the native one.
/// A forced native frame replaces the saved title-bar choice for this run only; the choice itself
/// is not changed.
pub(crate) fn frame_for(
    build: Option<u32>,
    renderer: eframe::Renderer,
    saved: craft::window::policy::TitleBarPref,
    backend: craft::window::policy::Backend,
) -> (craft::window::policy::Decision, bool) {
    use craft::window::{Prefix, policy::decide_for};
    let (pref, requires_native_frame) = applied_title_bar(build, renderer, saved);
    (decide_for(Prefix::new("PDFCRAFT"), backend, pref), requires_native_frame)
}

/// The title-bar choice the frame is decided with, and whether the driver forced it. The forced
/// frame is applied as the choice, so `PDFCRAFT_TITLEBAR`, which wins over the choice, still wins.
fn applied_title_bar(
    build: Option<u32>,
    renderer: eframe::Renderer,
    saved: craft::window::policy::TitleBarPref,
) -> (craft::window::policy::TitleBarPref, bool) {
    let requires_native_frame = requires_native_frame(build, renderer);
    (if requires_native_frame { craft::window::policy::TitleBarPref::System } else { saved }, requires_native_frame)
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
        for build in [None, Some(9600)] {
            assert!(!requires_native_frame(build, Glow));
        }
    }

    /// The same caption-height offset is reported with the OpenGL renderer on Windows 11 (#9841,
    /// #9040, #9548), so the native frame is forced there too; wgpu keeps the app's own bar.
    #[test]
    fn windows_11_glow_uses_native_decorations() {
        for build in [22000, 22631, 26100, 26300] {
            assert!(requires_native_frame(Some(build), Glow));
            assert!(!requires_native_frame(Some(build), Wgpu));
        }
    }

    /// The forced frame replaces the saved choice, not `PDFCRAFT_TITLEBAR`: a person who asked for
    /// the app's bar through the variable still gets it.
    #[test]
    fn the_title_bar_variable_wins_over_a_forced_native_frame() {
        use craft::window::{
            desktop::{Desktop, DesktopKind},
            policy::{Backend, Frame, Os, Runtime, TitleBarPref, WindowKind, decide},
        };
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        let frame = |pref, env| decide(Os::Windows, Runtime::Native, Backend::from_env(), &desktop, WindowKind::Main, pref, env).frame;
        for build in [19045, 26100] {
            let (pref, forced) = applied_title_bar(Some(build), Glow, TitleBarPref::Integrated);
            assert!(forced);
            assert_eq!(frame(pref, None), Frame::Native);
            assert!(matches!(frame(pref, Some("app")), Frame::Integrated(_)));
        }
    }

    #[test]
    fn a_build_number_is_read_from_the_registry_text() {
        assert_eq!(parse_build("19045"), Some(19045));
        assert_eq!(parse_build(" 22631\0"), Some(22631));
        for bad in ["", "abc", "-1", "19045.1"] {
            assert_eq!(parse_build(bad), None);
        }
    }

    #[test]
    fn a_driver_that_needs_the_native_frame_overrides_the_saved_choice_for_this_run() {
        use craft::window::{
            Prefix,
            policy::{Backend, TitleBarPref, decide_for},
        };
        let backend = Backend::from_env();
        let decide = |pref| decide_for(Prefix::new("PDFCRAFT"), backend, pref);
        for saved in [TitleBarPref::Integrated, TitleBarPref::System] {
            let (frame, forced) = frame_for(Some(19045), Glow, saved, backend);
            assert!(forced);
            assert_eq!(frame, decide(TitleBarPref::System));
            let (frame, forced) = frame_for(Some(19045), Wgpu, saved, backend);
            assert!(!forced);
            assert_eq!(frame, decide(saved));
            let (frame, forced) = frame_for(Some(26100), Glow, saved, backend);
            assert!(forced);
            assert_eq!(frame, decide(TitleBarPref::System));
            let (frame, forced) = frame_for(Some(26100), Wgpu, saved, backend);
            assert!(!forced);
            assert_eq!(frame, decide(saved));
        }
    }
}
