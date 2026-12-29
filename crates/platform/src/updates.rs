//! PdfCraft-specific manual download policy shared by the desktop and offline inspector.
use craft::update::{
    Asset, PackageKind, Platform, Release,
    platform::{parse_asset_name, pick_asset},
    release::{expected_download_url, same_download_url},
    suite::PDFCRAFT,
    version,
};

/// The shared picker matches OS, architecture and format. Also bind the file to the
/// advertised version and PdfCraft's own repository before offering it to a user.
pub fn manual_package(release: &Release, platform: Platform, kind: PackageKind) -> Option<&Asset> {
    let stems: Vec<_> = PDFCRAFT.stems().collect();
    let (asset, _) = pick_asset(release, &stems, platform, &[kind])?;
    let filename = parse_asset_name(&asset.name, &stems)?;
    let version = version::parse(&filename.version)?;
    let tag = version::parse(&release.tag);
    if release.version.as_ref().or(tag.as_ref()) != Some(&version) || tag.is_some_and(|tag| tag != version) {
        return None;
    }
    let expected = expected_download_url(PDFCRAFT.repo, &release.tag, &asset.name)?;
    same_download_url(&asset.url, &expected).then_some(asset)
}
