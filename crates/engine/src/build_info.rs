//! What this build calls itself. A local or patched build sets `PDFCRAFT_BUILD_LABEL` at compile
//! time (`PDFCRAFT_BUILD_LABEL=titlebar cargo build`, or through `packaging/linux/package.sh`), so
//! it can be told from the release of the same version. The version itself stays the release's:
//! the update check compares it with published releases.

/// The release version from the workspace `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The compile-time build label, if any.
pub const LABEL: Option<&str> = option_env!("PDFCRAFT_BUILD_LABEL");

/// The version as shown to people: `0.7.1`, or `0.7.1 (titlebar)` for a labelled build.
pub fn version() -> String {
    describe(VERSION, LABEL)
}

/// The commit this build was made from (`PDFCRAFT_BUILD_SHA`, set by `packaging/env.sh`), if recorded.
pub const COMMIT: Option<&str> = option_env!("PDFCRAFT_BUILD_SHA");

/// The UTC date of the build, `YYYY-MM-DD` (`PDFCRAFT_BUILD_DATE`, set by `packaging/env.sh`), if recorded.
pub const DATE: Option<&str> = option_env!("PDFCRAFT_BUILD_DATE");

/// What the renderer line says when the app was not told which one draws (a headless run, a test).
pub const RENDERER_UNKNOWN: &str = "unknown";

/// The renderer line for a wgpu adapter: `GPU, AMD Radeon (TM) Graphics (Dx12, IntegratedGpu)`, or `Software, ...`
/// when the adapter is a CPU rasteriser.
pub fn renderer_wgpu(name: &str, backend: &str, device_type: &str, software: bool) -> String {
    format!("{}, {name} ({backend}, {device_type})", if software { "Software" } else { "GPU" })
}

/// The text the About window's Copy button puts on the clipboard, for a bug report:
///
/// ```text
/// PdfCraft 0.7.1 (c8cf30aa, built 2026-12-02)
/// OS: windows x86_64
/// Renderer: GPU, AMD Radeon (TM) Graphics (Dx12, IntegratedGpu)
/// ```
///
/// A build that recorded no commit or date leaves those out of the parentheses (a labelled build keeps its
/// label there), and a missing renderer reads `unknown`.
pub fn about_text(version: &str, commit: Option<&str>, date: Option<&str>, os: &str, arch: &str, renderer: Option<&str>) -> String {
    let commit = commit.map(str::trim).filter(|c| !c.is_empty()).map(|c| c.chars().take(8).collect::<String>());
    let date = date.map(str::trim).filter(|d| !d.is_empty()).map(|d| format!("built {d}"));
    let details = [commit, date].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let version = if details.is_empty() { version.to_owned() } else { format!("{version} ({details})") };
    let renderer = renderer.map(str::trim).filter(|r| !r.is_empty()).unwrap_or(RENDERER_UNKNOWN);
    format!("PdfCraft {version}\nOS: {os} {arch}\nRenderer: {renderer}")
}

/// [`about_text`] for this build and machine, over the renderer the app reports.
pub fn about_text_here(renderer: Option<&str>) -> String {
    about_text(&version(), COMMIT, DATE, std::env::consts::OS, std::env::consts::ARCH, renderer)
}

fn describe(version: &str, label: Option<&str>) -> String {
    match label.map(str::trim).filter(|l| !l.is_empty()) {
        Some(label) => format!("{version} ({label})"),
        None => version.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{about_text, describe, renderer_wgpu};

    #[test]
    fn a_label_follows_the_version_and_a_blank_one_is_ignored() {
        assert_eq!(describe("0.7.1", None), "0.7.1");
        assert_eq!(describe("0.7.1", Some("")), "0.7.1");
        assert_eq!(describe("0.7.1", Some("  ")), "0.7.1");
        assert_eq!(describe("0.7.1", Some("titlebar")), "0.7.1 (titlebar)");
    }

    #[test]
    fn about_text_lists_version_build_machine_and_renderer() {
        let sha = "c8cf30aa1b2c3d4e5f60718293a4b5c6d7e8f901";
        let text = about_text(
            "0.7.1",
            Some(sha),
            Some("2026-12-02"),
            "windows",
            "x86_64",
            Some(&renderer_wgpu("AMD Radeon", "Dx12", "IntegratedGpu", false)),
        );
        assert_eq!(text, "PdfCraft 0.7.1 (c8cf30aa, built 2026-12-02)\nOS: windows x86_64\nRenderer: GPU, AMD Radeon (Dx12, IntegratedGpu)");
    }

    #[test]
    fn about_text_falls_back_when_the_build_or_renderer_is_unknown() {
        assert_eq!(
            about_text("0.7.1 (titlebar)", None, None, "linux", "aarch64", None),
            "PdfCraft 0.7.1 (titlebar)\nOS: linux aarch64\nRenderer: unknown"
        );
        assert!(about_text("1", Some(" "), Some("2026-12-02"), "linux", "x", Some(" ")).starts_with("PdfCraft 1 (built 2026-12-02)\n"));
        assert!(about_text("1", Some("abc"), None, "linux", "x", None).starts_with("PdfCraft 1 (abc)\n"));
        assert!(renderer_wgpu("llvmpipe", "Vulkan", "Cpu", true).starts_with("Software, llvmpipe"));
    }
}
