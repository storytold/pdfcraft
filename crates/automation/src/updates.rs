//! Evaluate supplied release metadata without a network, installation or filesystem probe.
use crate::error::{Result, ToolError};
use crate::json::Args;
use craft::update::{Arch, Os, PackageKind, platform::Platform, release::parse_github_release, suite::PDFCRAFT, version};
use serde_json::{Value, json};

pub(crate) const PLATFORMS: &[&str] = &["windows", "macos", "linux", "freebsd", "unsupported"];
pub(crate) const ARCHITECTURES: &[&str] = &["x86", "x64", "arm64", "riscv64", "unknown"];
pub(crate) const INSTALLATIONS: &[&str] =
    &["windows_msi", "windows_portable", "mac_app", "appimage", "deb", "rpm", "arch", "tar_gz", "flatpak", "unknown", "development"];

pub(super) fn update_release_info(args: &Args<'_>) -> Result<Value> {
    let metadata = args.str("metadata_json")?;
    let installed = args.str("installed_version")?;
    if metadata.len() > 1024 * 1024 || installed.len() > 128 {
        return Err(ToolError::InvalidArgs("Release metadata or version is too long".into()));
    }
    let installed = version::parse(installed).ok_or_else(|| Args::wrong("installed_version", "a version"))?;
    let release = parse_github_release(metadata, PDFCRAFT.repo).map_err(ToolError::InvalidArgs)?;
    let parsed: Value = serde_json::from_str(metadata).map_err(|_| Args::wrong("metadata_json", "release JSON"))?;
    let draft = parsed["draft"].as_bool().unwrap_or(false);
    let stable = !draft && !release.prerelease && release.version.as_ref().is_some_and(version::is_stable);
    let newer = stable && release.version.as_ref().is_some_and(|v| version::is_newer(v, &installed));
    let choice = |field: &str, values: &[&str]| {
        let value = args.str(field)?;
        if values.contains(&value) { Ok(value) } else { Err(Args::wrong(field, "a supported value")) }
    };
    let os = choice("platform", PLATFORMS)?;
    let arch = choice("architecture", ARCHITECTURES)?;
    let installation = choice("installation", INSTALLATIONS)?;
    let (selection, package) = if !stable {
        ("non_stable", None)
    } else if installation == "flatpak" {
        ("managed", None)
    } else if let Some((platform, kind)) = target(os, arch, installation) {
        match pdfcraft_platform::updates::manual_package(&release, platform, kind) {
            Some(asset) => ("package", Some(asset)),
            None => ("missing", None),
        }
    } else {
        ("unknown", None)
    };
    Ok(json!({"version":release.version,"url":release.html_url,"notes":release.notes,"draft":draft,"prerelease":release.prerelease,
              "newer":newer,"package":package,"selection":selection}))
}

fn target(os: &str, arch: &str, installation: &str) -> Option<(Platform, PackageKind)> {
    let os = match os {
        "windows" => Os::Windows,
        "macos" => Os::MacOs,
        "linux" => Os::Linux,
        "freebsd" => Os::FreeBsd,
        _ => return None,
    };
    let arch = match arch {
        "x86" => Arch::X86,
        "x64" => Arch::X64,
        "arm64" => Arch::Arm64,
        "riscv64" => Arch::Riscv64,
        _ => return None,
    };
    let kind = match (os, installation) {
        (Os::Windows, "windows_msi") => PackageKind::Msi,
        (Os::Windows, "windows_portable") => PackageKind::PortableZip,
        (Os::MacOs, "mac_app") => PackageKind::Dmg,
        (Os::Linux, "appimage") => PackageKind::AppImage,
        (Os::Linux, "deb") => PackageKind::Deb,
        (Os::Linux, "rpm") => PackageKind::Rpm,
        (Os::Linux, "arch") => PackageKind::ArchPkg,
        (Os::Linux | Os::FreeBsd, "tar_gz") => PackageKind::TarGz,
        _ => return None,
    };
    Some((Platform { os, arch }, kind))
}

#[test]
fn offline_metadata_checks_use_the_release_asset_and_ignore_drafts() {
    let file = "pdfcraft-99.0.0-windows-x64.msi";
    let url = format!("https://github.com/storytold/pdfcraft/releases/download/v99.0.0/{file}");
    let mut metadata = json!({"tag_name":"v99.0.0","body":"Offline notes","assets":[{"name":file,"browser_download_url":url,"size":42}]});
    let evaluate = |metadata: &Value| {
        let args = json!({"metadata_json":metadata.to_string(),"installed_version":"1.2.3","platform":"windows","architecture":"x64","installation":"windows_msi"});
        update_release_info(&Args(&args)).unwrap()
    };
    let offered = evaluate(&metadata);
    assert_eq!(offered["package"]["url"], url);
    assert_eq!(offered["notes"], "Offline notes");
    assert_eq!(offered["newer"], true);
    metadata["tag_name"] = json!("v100.0.0");
    metadata["assets"][0]["browser_download_url"] = json!(url.replace("v99.0.0", "v100.0.0"));
    assert_eq!(evaluate(&metadata)["selection"], "missing");
    metadata["tag_name"] = json!("v99.0.0");
    metadata["assets"][0]["browser_download_url"] = json!(url);
    metadata["draft"] = json!(true);
    assert!(evaluate(&metadata)["package"].is_null());
    metadata["draft"] = json!(false);
    metadata["assets"][0]["browser_download_url"] = json!("https://unrelated.invalid/file.msi");
    assert_eq!(evaluate(&metadata)["selection"], "missing");
}

#[test]
fn invalid_context_is_rejected_even_for_managed_and_draft_releases() {
    for draft in [false, true] {
        let release = json!({"tag_name":"v99.0.0", "draft":draft});
        let args = json!({"metadata_json":release.to_string(), "installed_version":"1.0.0", "platform":"linux","architecture":"x64","installation":"flatpak"});
        assert!(update_release_info(&Args(&args)).is_ok());
        for field in ["platform", "architecture", "installation"] {
            for value in [json!({}), json!([]), json!("invalid")] {
                let mut invalid = args.clone();
                invalid[field] = value;
                assert!(update_release_info(&Args(&invalid)).is_err());
            }
        }
    }
}
