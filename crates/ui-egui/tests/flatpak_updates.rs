//! Release and source Flatpaks grant the same permissions, and none for an updater: PiDF has no
//! update check (it makes no network request of its own), so nothing may run Flatpak commands on
//! the host.
fn finish_args(manifest: &str) -> Vec<&str> {
    manifest
        .split("finish-args:")
        .nth(1)
        .unwrap_or_default()
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with(' ') || line.starts_with('#'))
        .filter_map(|line| line.trim().strip_prefix("- "))
        .map(|arg| arg.trim_matches(['\'', '"']))
        .collect()
}

#[test]
fn flatpak_permissions_agree_and_grant_no_updater() {
    let manifests = [
        include_str!("../../../packaging/linux/flatpak/io.github.sourishmaniyar.pidf.bundle.yml"),
        include_str!("../../../packaging/linux/flatpak/io.github.sourishmaniyar.pidf.yml"),
    ];
    let args = manifests.map(finish_args);
    assert!(!args[0].is_empty(), "the bundle manifest's finish-args were not found");
    assert_eq!(args[0], args[1], "source and release permissions must agree");
    for permissions in args {
        // The session bus name the removed updater used to run `flatpak update` on the host.
        assert!(!permissions.contains(&"--talk-name=org.freedesktop.Flatpak"), "an updater permission is back: {permissions:?}");
    }
}
