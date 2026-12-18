//! Build-time channel is distinct from a launch selector. A runtime environment cannot promote a stable build.

pub use craft_nightly::BuildFlavor;

pub const COMPILED: BuildFlavor = if cfg!(pdfcraft_nightly_v1) { BuildFlavor::NightlyV1 } else { BuildFlavor::Stable };

/// The packaging/version probe must work even when no profile location can be resolved.
pub fn version_query(args: &[std::ffi::OsString]) -> bool {
    matches!(args, [arg] if arg == "--version" || arg == "-V")
}

pub fn needs_native_error(flavor: BuildFlavor, desktop_session: bool) -> bool {
    desktop_session && flavor == BuildFlavor::NightlyV1
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn version(flavor: BuildFlavor, stable: &str) -> String {
    match flavor {
        BuildFlavor::Stable => stable.to_owned(),
        BuildFlavor::NightlyV1 => format!("{stable} (nightly-v1)"),
    }
}

#[cfg(test)]
mod tests {
    use super::{BuildFlavor, needs_native_error, version};

    #[test]
    fn plain_version_queries_are_unambiguous() {
        assert!(super::version_query(&["--version".into()]));
        assert!(super::version_query(&["-V".into()]));
        assert!(!super::version_query(&["--".into(), "--version".into()]));
        assert!(!super::version_query(&["--version".into(), "example".into()]));
    }

    #[test]
    fn only_a_nightly_desktop_refusal_requests_a_native_dialog() {
        assert!(needs_native_error(BuildFlavor::NightlyV1, true));
        assert!(!needs_native_error(BuildFlavor::NightlyV1, false));
        assert!(!needs_native_error(BuildFlavor::Stable, true));
        assert!(!needs_native_error(BuildFlavor::Stable, false));
    }

    #[test]
    fn nightly_version_format_distinguishes_channel() {
        assert_eq!(version(BuildFlavor::Stable, "0.22.0"), "0.22.0");
        assert_eq!(version(BuildFlavor::NightlyV1, "0.22.0"), "0.22.0 (nightly-v1)");
    }
}
