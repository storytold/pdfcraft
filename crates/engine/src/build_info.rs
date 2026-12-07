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
    version_reported(None)
}

/// [`version`] for the version the running app gives for itself (a nightly's own version string); none,
/// or a blank one, reads as the release version.
pub fn version_reported(reported: Option<&str>) -> String {
    describe(effective_version(reported), LABEL)
}

/// The version the app reports when it gives one, else the release version.
fn effective_version(reported: Option<&str>) -> &str {
    reported.map(str::trim).filter(|v| !v.is_empty()).unwrap_or(VERSION)
}

/// What the renderer line says when the app was not told which one draws (a headless run, a test).
pub const RENDERER_UNKNOWN: &str = "unknown";

/// What the OS line says when neither an OS nor an architecture is known.
pub const OS_UNKNOWN: &str = "unknown";

/// The renderer line for a wgpu adapter: `GPU, AMD Radeon (TM) Graphics (Dx12, IntegratedGpu)`, or `Software, ...`
/// when the adapter is a CPU rasteriser.
pub fn renderer_wgpu(name: &str, backend: &str, device_type: &str, software: bool) -> String {
    format!("{}, {name} ({backend}, {device_type})", if software { "Software" } else { "GPU" })
}

/// The text the About window's Copy button puts on the clipboard, for a bug report:
///
/// ```text
/// PdfCraft 0.7.1 (titlebar, c8cf30aa, built 2026-12-02)
/// OS: windows x86_64
/// Renderer: GPU, AMD Radeon (TM) Graphics (Dx12, IntegratedGpu)
/// ```
///
/// The label, the commit (8 characters) and the build date share one group after the version; a group with
/// none of them is left out. A missing renderer reads `unknown`, and a blank OS leaves the architecture alone
/// (both blank reads `unknown`). The commit and date come from the host app (not this crate, whose rebuild
/// they would force on every commit).
pub fn about_text(
    version: &str,
    label: Option<&str>,
    commit: Option<&str>,
    date: Option<&str>,
    os: &str,
    arch: &str,
    renderer: Option<&str>,
) -> String {
    fn clean(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|v| !v.is_empty())
    }
    let commit = clean(commit).map(|c| c.chars().take(8).collect::<String>());
    let date = clean(date).map(|d| format!("built {d}"));
    let label = clean(label).map(str::to_owned);
    let details = [label, commit, date].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let version = if details.is_empty() { version.to_owned() } else { format!("{version} ({details})") };
    let renderer = clean(renderer).unwrap_or(RENDERER_UNKNOWN);
    let machine = [clean(Some(os)), clean(Some(arch))].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let machine = if machine.is_empty() { OS_UNKNOWN } else { &machine };
    format!("PdfCraft {version}\nOS: {machine}\nRenderer: {renderer}")
}

/// [`about_text`] for this build's label and this machine, over the version, commit, date and renderer the
/// app reports. The version is the one the running app gives for itself (a nightly's own version string);
/// a host that gives none, or a blank one, reads as the release version.
pub fn about_text_here(version: Option<&str>, commit: Option<&str>, date: Option<&str>, renderer: Option<&str>) -> String {
    about_text(effective_version(version), LABEL, commit, date, os_name(std::env::consts::OS), std::env::consts::ARCH, renderer)
}

/// The OS name to show for `std::env::consts::OS`: WebAssembly has no operating system of its own, so its
/// empty name reads `web`.
fn os_name(os: &str) -> &str {
    if os.is_empty() { "web" } else { os }
}

fn describe(version: &str, label: Option<&str>) -> String {
    match label.map(str::trim).filter(|l| !l.is_empty()) {
        Some(label) => format!("{version} ({label})"),
        None => version.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{about_text, about_text_here, describe, os_name, renderer_wgpu};

    #[test]
    fn a_label_follows_the_version_and_a_blank_one_is_ignored() {
        assert_eq!(describe("0.7.1", None), "0.7.1");
        assert_eq!(describe("0.7.1", Some("")), "0.7.1");
        assert_eq!(describe("0.7.1", Some("  ")), "0.7.1");
        assert_eq!(describe("0.7.1", Some("titlebar")), "0.7.1 (titlebar)");
    }

    /// The positions of `parts` in `text`, which must all be there, in this order.
    fn in_order(text: &str, parts: &[&str]) -> bool {
        let mut from = 0;
        parts.iter().all(|part| match text[from..].find(part) {
            Some(at) => {
                from += at + part.len();
                true
            }
            None => false,
        })
    }

    #[test]
    fn about_text_lists_version_build_machine_and_renderer() {
        let sha = "c8cf30aa1b2c3d4e5f60718293a4b5c6d7e8f901";
        let renderer = renderer_wgpu("AMD Radeon", "Dx12", "IntegratedGpu", false);
        let text = about_text("0.7.1", None, Some(sha), Some("2026-12-02"), "windows", "x86_64", Some(&renderer));
        assert!(in_order(&text, &["PdfCraft 0.7.1", "c8cf30aa", "2026-12-02", "OS: windows x86_64", "Renderer: ", &renderer]), "{text}");
        assert!(!text.contains("c8cf30aa1"), "only 8 characters of the commit: {text}");
    }

    #[test]
    fn a_labelled_build_has_one_group_after_the_version() {
        let text = about_text("0.7.1", Some("titlebar"), Some("c8cf30aa1b2c"), Some("2026-12-02"), "linux", "x86_64", None);
        let first_line = text.lines().next().unwrap_or_default();
        assert_eq!(first_line.matches('(').count(), 1, "one parenthesised group: {text}");
        assert_eq!(first_line.matches(')').count(), 1, "one parenthesised group: {text}");
        let open = first_line.find('(').unwrap_or(0);
        let close = first_line.find(')').unwrap_or(0);
        assert!(first_line.starts_with("PdfCraft 0.7.1") && open > "PdfCraft 0.7.1".len() - 1 && close > open, "{text}");
        assert!(in_order(&first_line[open..=close], &["titlebar", "c8cf30aa", "2026-12-02"]), "{text}");
        assert!(in_order(&text, &["(", ")", "\nOS: linux x86_64"]), "{text}");
        assert!(!first_line.contains("c8cf30aa1"), "8-character commit: {text}");
        let label_only = about_text("0.7.1", Some("titlebar"), None, None, "linux", "x86_64", None);
        let line = label_only.lines().next().unwrap_or_default();
        assert!(line.starts_with("PdfCraft 0.7.1"), "{label_only}");
        let group = line.strip_prefix("PdfCraft 0.7.1").unwrap_or_default().trim();
        assert!(group.starts_with('(') && group.ends_with(')') && group.matches('(').count() == 1, "{label_only}");
        assert_eq!(group.trim_matches(|c| c == '(' || c == ')'), "titlebar", "the group holds only the label: {label_only}");
    }

    #[test]
    fn a_blank_os_keeps_the_architecture_without_a_double_space() {
        let text = about_text("0.7.1", None, None, None, "", "wasm32", None);
        assert!(!text.contains("OS:  "), "{text}");
        assert!(in_order(&text, &["OS: wasm32\n", "Renderer: unknown"]), "{text}");
        let both = about_text("0.7.1", None, None, None, " ", " ", None);
        let line = both.lines().nth(1).unwrap_or_default();
        assert!(line.starts_with("OS: ") && line.len() > 4, "{both}");
        assert!(!line.contains("  ") && !line.ends_with(' '), "{both}");
    }

    #[test]
    fn about_text_falls_back_when_the_build_or_renderer_is_unknown() {
        let bare = about_text("0.7.1", None, None, None, "linux", "aarch64", None);
        assert!(in_order(&bare, &["PdfCraft 0.7.1\n", "OS: linux aarch64", "Renderer: unknown"]), "{bare}");
        assert!(!bare.contains('('), "{bare}");
        assert!(about_text("1", None, Some(" "), Some("2026-12-02"), "linux", "x", Some(" ")).starts_with("PdfCraft 1 (built 2026-12-02)\n"));
        assert!(about_text("1", None, Some("abc"), None, "linux", "x", None).starts_with("PdfCraft 1 (abc)\n"));
        assert!(renderer_wgpu("llvmpipe", "Vulkan", "Cpu", true).starts_with("Software, llvmpipe"));
    }

    #[test]
    fn an_empty_os_name_reads_as_the_web_and_others_pass_through() {
        assert_eq!(os_name(""), "web");
        for os in ["linux", "macos", "windows"] {
            assert_eq!(os_name(os), os);
        }
    }

    #[test]
    fn the_copied_text_carries_the_version_the_app_reports() {
        let nightly = "0.22.0-nightly.20261129.17.1.gabcdef012345";
        let text = about_text_here(Some(nightly), None, None, None);
        assert!(text.lines().next().is_some_and(|l| l.contains(nightly)), "{text}");
        for missing in [None, Some(" ")] {
            let text = about_text_here(missing, None, None, None);
            assert!(text.lines().next().is_some_and(|l| l.contains(super::VERSION)), "{text}");
        }
    }
}
