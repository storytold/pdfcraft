use craft::host::target::Backend;
use craft::window::Prefix;
use craft::window::policy::{self, Decision, Frame, TitleBarPref};

/// The root window's frame for `pref`: a driver that needs the native frame forces it, even when the
/// saved choice or `PDFCRAFT_TITLEBAR` asks for the app's own bar.
pub fn root_frame(requires_native_frame: bool, pref: TitleBarPref, backend: Backend) -> Decision {
    let decision = policy::decide_for(Prefix::new("PDFCRAFT"), backend, pref);
    force_native_frame(decision, requires_native_frame)
}

/// Replaces the decided frame with the native one when `required`, keeping everything else.
pub fn force_native_frame(mut decision: Decision, required: bool) -> Decision {
    if required {
        decision.frame = Frame::Native;
    }
    decision
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::window::policy::{Desktop, DesktopKind, Os, Runtime, WindowKind};

    #[test]
    fn a_required_native_frame_wins_over_an_app_title_bar_override() {
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        let decided = policy::decide(Os::Windows, Runtime::Native, Backend::X11, &desktop, WindowKind::Main, TitleBarPref::System, Some("app"));
        assert!(matches!(decided.frame, Frame::Integrated(_)), "the override asks for the app's own bar");
        assert_eq!(force_native_frame(decided.clone(), true).frame, Frame::Native);
        assert_eq!(force_native_frame(decided.clone(), false).frame, decided.frame);
    }
}
